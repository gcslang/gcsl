//! GCSL 2's type checker.
//!
//! Checking gives every expression of a program a type, resolves every
//! name to the binding it refers to, reports what does not fit, and lowers
//! the program to an [`ir::Program`] in which every operation is resolved
//! to the types it works on. A program is only produced when there are no
//! errors, so the runtime can rely on it.
//!
//! A program is checked from answers: what it declares ([`Declared`]),
//! each top-level definition checked alone
//! ([`Declared::check_definition`]), and the rest checked from those
//! ([`Declared::check_program`], [`Declared::check_units`]). The `gcsl2`
//! crate asks for these as questions of its engine, which answers each
//! once, on any thread; this crate does not depend on the engine.
//!
//! An expression that is already wrong, because of a syntax error or an
//! error in its operands, has the type [`Ty::Error`]. Operators accept it
//! silently, so one mistake is reported once, not again by everything
//! around it.
//!
//! # Bindings
//!
//! Every binding, and every assignment to a mutable one, gets a slot of its
//! own in the program, whose value is computed when first needed. A
//! mutable binding is a sequence of slots: assigning to it gives its name a
//! new slot from there on, and changes nothing that already refers to the
//! old one. So changing a binding is not an effect, and unordered code
//! stays lazy however its bindings change.
//!
//! # Types
//!
//! An inferred type never constrains, and a written type always does.
//! Inference keeps literal types, including in an object's fields. Each
//! value a binding takes has a type of its own: a binding whose type is
//! inferred takes the type of whatever is assigned to it, the union where
//! branches join, and the union over every iteration of a loop, widened.
//! One whose type is written keeps it, and every value it is given must
//! fit it.
//!
//! Types and values share one namespace. A type declaration declares a
//! name, as a definition does, that can be used anywhere in its block.
//!
//! # The prelude
//!
//! Every file sees the prelude, a module of GCSL files ([`PRELUDE`], the
//! language's own, and [`PRELUDE_LIBRARY`], the library's): a scope around
//! every unit's chain, whose names a file's own hide. It holds declarations
//! only, traits, `impl` blocks and definitions, which are gathered before
//! the program is checked, and each is checked where it is first used. So
//! nothing in it is checked or run unless a program needs it. It can
//! import, as any module can: `print` imports `io`. See
//! [`Modules::set_prelude`].
//!
//! [`ir::Program`]: gcsl2_runtime::ir::Program

mod block;
mod complete;
mod control;
mod convert;
mod dotted;
mod explain;
mod expr;
pub mod facts;
mod failure;
mod flow;
mod function;
mod generic;
mod infer;
mod keys;
mod kinds;
mod layered;
mod list;
mod module;
mod named;
mod object;
mod operation;
mod promote;
mod properties;
mod replacement;
mod reports;
mod reuse;
mod shared;
mod steps;
mod string;
mod suggest;
mod test;
mod traits;
mod ty;
mod typevalue;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, FileId, Span};
use gcsl2_runtime::ir::{NodeId, NodeKind, Program, ProgramBuilder, Slot, SlotRef};
use gcsl2_syntax::{Parse, SyntaxNode};

pub use module::{
    Declarations, Modules, Unit, UnitFile, UnitId, declarations, prelude_declarations,
};
pub use operation::{ExternKind, ExternUse, HostDeclaration};
pub use reuse::{Baseline, ModuleAnalysis};
pub use shared::{Export, Member, Shared, export_of, exports_of, share};
pub use ty::{
    DeclId, DefKind, FnTy, Literal, NamedTy, ObjectTy, ParamTy, Role, Ty, TypeDef, TypeVar,
};

use crate::block::{BindingId, Scopes};
use crate::flow::Read;
use crate::promote::promoted;

/// How much of the stack checking takes before it stops, in units of
/// about a kibibyte of a build without optimizations: a thread's stack is
/// two mebibytes unless it is made larger, and this leaves room for what
/// runs before checking and for the deepest expression's own work.
pub const MAX_CHECK_DEPTH: usize = 1100;

/// Whether a diagnostic about the name `name`, not found, can offer
/// `candidate` as a name with a similar spelling, or `candidate` is
/// `name`: what a loader goes by to load the methods a program can be
/// offered, as well as those it uses.
pub fn may_suggest(name: &str, candidate: &str) -> bool {
    suggest::near(name, candidate)
}

/// A file of the prelude, as `gcsl2` was built with it: its text, and its
/// syntax tree, prepared when it was built from that same text, so that a
/// process builds the tree without parsing it. See `build.rs`.
#[derive(Clone, Copy, Debug)]
pub struct PreludeFile {
    /// Its name, as `print.gcsl`.
    pub name: &'static str,
    /// Its text.
    pub text: &'static str,
    /// Its tree, as [`gcsl2_syntax::prepared::prepare`] writes it, or
    /// nothing if its text did not parse cleanly.
    prepared: &'static Prepared,
    /// What it declares and reads, found from the same tree.
    pub names: PreludeNames,
}

/// A clean prepared tree has no file-specific diagnostics. Share its
/// immutable syntax only when this file still has the bundled text.
#[derive(Debug)]
struct Prepared {
    source: &'static str,
    tree: &'static [u8],
    parsed: std::sync::OnceLock<Parse>,
}

/// What a file of the prelude declares and reads, found when `gcsl2` was
/// built from the tree its text parses to: what a loader decides by
/// whether a program loads the file, without parsing it. See `build.rs`.
#[derive(Clone, Copy, Debug)]
pub struct PreludeNames {
    /// The names it declares publicly, as [`prelude_declarations`] finds
    /// them, in order.
    pub public: &'static [&'static str],
    /// Every name it reads, after a dot or not, in order.
    pub reads: &'static [&'static str],
    /// The names of the members of its top-level `impl`s, static ones
    /// included, in order.
    pub methods: &'static [&'static str],
    /// Whether it declares an `impl` at its top level.
    pub declares_impl: bool,
    /// Whether it declares an `impl` and each is inherent or of a trait
    /// the file declares privately: so no public trait's meaning needs
    /// it, and a program that names none of its methods need not load it.
    pub by_need: bool,
    /// Whether it has an `import`.
    pub imports: bool,
}

impl PreludeFile {
    /// Its syntax tree, as the file `file`: the tree prepared when `gcsl2`
    /// was built, or, if its text did not parse cleanly, its text parsed,
    /// with the problems found.
    pub fn parse(&self, file: FileId) -> Parse {
        if self.prepared.tree.is_empty() || self.text != self.prepared.source {
            gcsl2_syntax::parse(file, self.text)
        } else {
            self.prepared
                .parsed
                .get_or_init(|| gcsl2_syntax::prepared::rebuild(self.text, self.prepared.tree))
                .clone()
        }
    }

    /// Whether this exact tree came from the bundled file. A host can
    /// supply a different prelude under the same name.
    fn owns(&self, parse: &Parse) -> bool {
        self.prepared
            .parsed
            .get()
            .is_some_and(|tree| std::ptr::eq(&**tree.green(), &**parse.green()))
    }
}

/// The file `$name` of the prelude, with its tree and its names, all as the
/// build script wrote them.
macro_rules! prelude_file {
    ($name:literal) => {{
        const SOURCE: &str = include_str!(concat!(env!("OUT_DIR"), "/prelude/", $name));
        static PREPARED: Prepared = Prepared {
            source: SOURCE,
            tree: include_bytes!(concat!(env!("OUT_DIR"), "/prelude/", $name, ".tree")),
            parsed: std::sync::OnceLock::new(),
        };
        PreludeFile {
            name: $name,
            text: SOURCE,
            prepared: &PREPARED,
            names: include!(concat!(env!("OUT_DIR"), "/prelude/", $name, ".names.rs")),
        }
    }};
}

/// The language's file of the prelude, `prelude.gcsl`: see [`PRELUDE`].
pub const PRELUDE_FILE: PreludeFile = prelude_file!("prelude.gcsl");

/// The prelude: GCSL that every file sees, around its own scope. It is
/// the first file of the prelude's module: see [`Modules::set_prelude`].
pub const PRELUDE: &str = PRELUDE_FILE.text;

/// The prelude's other files, which the library writes over its standard
/// modules: `iterable.gcsl`, with the methods of every iterable beyond
/// `Iterable`'s own, `bytes.gcsl`, with `Bytes`, `objects.gcsl`, with the
/// methods of every object, `print.gcsl`, with `print` and `eprint`, which
/// import `io`, and `debug.gcsl`. A program loads one only if it can use a
/// name it declares, or always if it declares an `impl` of a public trait,
/// which is part of what the trait means. One whose `impl`s are all
/// inherent or of its own private traits ([`PreludeNames::by_need`]) is
/// loaded only if the program can use one of their methods. Those that
/// declare an `impl` come first.
pub const PRELUDE_LIBRARY: &[PreludeFile] = &[
    prelude_file!("iterable.gcsl"),
    prelude_file!("bytes.gcsl"),
    prelude_file!("objects.gcsl"),
    prelude_file!("print.gcsl"),
    prelude_file!("debug.gcsl"),
];

#[cfg(test)]
#[test]
fn each_file_of_the_prelude_is_prepared_as_its_text_parses() {
    for prelude in std::iter::once(&PRELUDE_FILE).chain(PRELUDE_LIBRARY) {
        assert!(
            !prelude.prepared.tree.is_empty(),
            "{} is prepared",
            prelude.name
        );
        let file = FileId::from_index(0);
        let parsed = gcsl2_syntax::parse(file, prelude.text);
        let bundled = prelude.parse(file);
        assert_eq!(bundled.green(), parsed.green(), "{}", prelude.name);
        assert!(prelude.owns(&bundled));
        assert!(!prelude.owns(&parsed));
        assert!(prelude.owns(&prelude.parse(FileId::from_index(1))));
        let mut changed = *prelude;
        changed.text = "let =";
        for index in [1, 2] {
            let file = FileId::from_index(index);
            let parse = changed.parse(file);
            assert!(!prelude.owns(&parse));
            assert_eq!(parse.diagnostics()[0].primary.span.file, file);
        }
    }
    let on_disk = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/prelude.gcsl"));
    assert_eq!(
        on_disk.as_deref().ok(),
        Some(PRELUDE),
        "the prelude is the file's text"
    );
}

/// The names the build script found for each file of the prelude are what
/// its text, parsed, declares and reads.
#[cfg(test)]
#[test]
fn each_file_of_the_prelude_has_the_names_its_text_declares_and_reads() {
    use gcsl2_syntax::SyntaxKind;
    use std::collections::BTreeSet;
    for prelude in std::iter::once(&PRELUDE_FILE).chain(PRELUDE_LIBRARY) {
        let file = FileId::from_index(0);
        let parse = gcsl2_syntax::parse(file, prelude.text);
        let declared = prelude_declarations(&[(file, &parse)]);
        let public: BTreeSet<&str> = declared.public_names().map(|name| &**name).collect();
        let reads: BTreeSet<String> = parse
            .syntax()
            .descendants()
            .filter(|node| node.kind() == SyntaxKind::NameRef)
            .filter_map(|node| {
                let token = node.first_token()?;
                gcsl2_syntax::name::text(token.kind(), token.text())
                    .ok()
                    .map(str::to_owned)
            })
            .collect();
        // Each definition and static value directly in the member list of
        // a top-level `impl`, by its name.
        let methods: BTreeSet<String> = parse
            .syntax()
            .children()
            .filter(|node| node.kind() == SyntaxKind::ImplDecl)
            .flat_map(|node| node.children())
            .filter(|node| node.kind() == SyntaxKind::MemberList)
            .flat_map(|node| node.children())
            .filter(|node| matches!(node.kind(), SyntaxKind::FnDef | SyntaxKind::StaticValue))
            .filter_map(|node| node.children().find_map(gcsl2_syntax::ast::Name::cast))
            .filter_map(|name| name.text())
            .collect();
        let declares_impl = parse
            .syntax()
            .children()
            .any(|node| node.kind() == SyntaxKind::ImplDecl);
        let imports = parse
            .syntax()
            .descendants()
            .any(|node| gcsl2_syntax::ast::Import::cast(node).is_some());
        let names = prelude.names;
        assert_eq!(
            names
                .methods
                .iter()
                .map(|&name| name.to_owned())
                .collect::<BTreeSet<_>>(),
            methods,
            "{}",
            prelude.name
        );
        assert_eq!(
            names.public.iter().copied().collect::<BTreeSet<_>>(),
            public,
            "{}",
            prelude.name
        );
        assert_eq!(
            names
                .reads
                .iter()
                .map(|&name| name.to_owned())
                .collect::<BTreeSet<_>>(),
            reads,
            "{}",
            prelude.name
        );
        assert_eq!(names.declares_impl, declares_impl, "{}", prelude.name);
        assert_eq!(names.imports, imports, "{}", prelude.name);
    }
    // What decides what a program loads: the always-loaded files declare
    // `impl`s, and only `print.gcsl` imports.
    let file = |name: &str| {
        PRELUDE_LIBRARY
            .iter()
            .find(|prelude| prelude.name == name)
            .expect("the library has the file")
            .names
    };
    assert!(file("iterable.gcsl").declares_impl && !file("iterable.gcsl").imports);
    assert!(file("print.gcsl").imports && file("print.gcsl").public.contains(&"print"));
    // Which are loaded by need: `iterable.gcsl` and `objects.gcsl`, whose
    // `impl`s are inherent or of their own private traits (`Ordering` and
    // the arithmetic ones), and not `bytes.gcsl`, whose `impl Comparable
    // for Bytes` is part of what `Comparable` means.
    let by_need: Vec<&str> = PRELUDE_LIBRARY
        .iter()
        .filter(|prelude| prelude.names.by_need)
        .map(|prelude| prelude.name)
        .collect();
    assert_eq!(by_need, ["iterable.gcsl", "objects.gcsl"]);
    assert!(file("bytes.gcsl").declares_impl);
    // A file loaded by need names nothing public, and has no member the
    // language calls without its name being written: a member of a public
    // trait of the prelude, other than the convenience methods of
    // Iterable and Stream, which are called by name.
    let file = FileId::from_index(0);
    let parse = PRELUDE_FILE.parse(file);
    let unnamed: BTreeSet<String> = parse
        .root()
        .statements()
        .filter_map(|statement| match statement {
            gcsl2_syntax::ast::Stmt::TypeDecl(decl) if decl.let_token().is_none() => Some(decl),
            _ => None,
        })
        .filter(|decl| {
            decl.names()
                .first()
                .and_then(gcsl2_syntax::ast::Name::text)
                .is_some_and(|name| !matches!(name.as_str(), "Iterable" | "Stream"))
        })
        .flat_map(|decl| {
            decl.syntax()
                .descendants()
                .filter(|node| node.kind() == SyntaxKind::FnDef)
                .filter_map(|node| node.children().find_map(gcsl2_syntax::ast::Name::cast))
                .filter_map(|name| name.text())
                .collect::<Vec<_>>()
        })
        .chain(["iterate".to_owned(), "next".to_owned()])
        .collect();
    assert!(unnamed.contains("compare") && unnamed.contains("equalBy"));
    for prelude in PRELUDE_LIBRARY
        .iter()
        .filter(|prelude| prelude.names.by_need)
    {
        assert!(prelude.names.public.is_empty(), "{}", prelude.name);
        for method in prelude.names.methods {
            assert!(!unnamed.contains(*method), "{}: {method}", prelude.name);
        }
    }
}

/// Every name that a file of the prelude reads after a dot and that
/// another, loaded by need, has a method of is read inside a member of that
/// same name, which a program reaches only by writing the name, so that the
/// file is loaded too; or is one of a few read on a value whose type has a
/// method of its own of the name in `prelude.gcsl`, which the method of a
/// file loaded by need is never found for. So what the prelude's own files
/// read decides nothing about which files a program loads, and the loader
/// does not look at it. A name read anywhere else fails this, and needs
/// looking at.
#[cfg(test)]
#[test]
fn what_the_prelude_reads_after_a_dot_needs_no_file_loaded_by_need() {
    use gcsl2_syntax::SyntaxKind;
    // Each read elsewhere, by the file, the definition it is read in and
    // the name, as many times as it is read: `String`'s `isEmpty` and
    // `len`, `List<T>`'s `len`, `filter` and `isEmpty` (an iterable's),
    // none of them an object's,
    // which is all `objects.gcsl` gives them to.
    let mut known = vec![
        ("iterable.gcsl", "get", "len"),
        ("iterable.gcsl", "joined", "len"),
        ("iterable.gcsl", "mergeSorted", "len"),
        ("iterable.gcsl", "repeated", "isEmpty"),
        ("iterable.gcsl", "reverse", "len"),
        ("iterable.gcsl", "unique", "len"),
        ("iterable.gcsl", "without", "filter"),
        ("prelude.gcsl", "isBlank", "isEmpty"),
        ("prelude.gcsl", "padString", "len"),
        ("prelude.gcsl", "take", "len"),
    ];
    known.extend([("prelude.gcsl", "compare", "len"); 6]);
    known.sort_unstable();
    let mut found = Vec::new();
    for prelude in std::iter::once(&PRELUDE_FILE).chain(PRELUDE_LIBRARY) {
        // The methods of the other files loaded by need.
        let by_need: Vec<&str> = PRELUDE_LIBRARY
            .iter()
            .filter(|other| other.names.by_need && other.name != prelude.name)
            .flat_map(|other| other.names.methods.iter().copied())
            .collect();
        let parse = prelude.parse(FileId::from_index(0));
        for node in parse.syntax().descendants() {
            if node.kind() != SyntaxKind::NameRef || !gcsl2_syntax::ast::is_field_name(&node) {
                continue;
            }
            let Some(name) = node.first_token().map(|token| token.text().to_owned()) else {
                continue;
            };
            if !by_need.contains(&&*name) {
                continue;
            }
            // The innermost definition it is read in.
            let within = node
                .ancestors()
                .filter(|node| node.kind() == SyntaxKind::FnDef)
                .find_map(|node| node.children().find_map(gcsl2_syntax::ast::Name::cast))
                .and_then(|name| name.text())
                .unwrap_or_default();
            if within != name {
                found.push((prelude.name, within, name));
            }
        }
    }
    found.sort_unstable();
    let known: Vec<(&str, String, String)> = known
        .iter()
        .map(|&(file, within, name)| (file, within.to_owned(), name.to_owned()))
        .collect();
    assert_eq!(found, known);
}

/// No two `impl`s of the language's prelude conflict, which is why a
/// program does not compare them: compared here, with every file of the
/// library that declares one. An `impl` added to the prelude that does
/// conflict is reported only when they are compared.
#[cfg(test)]
#[test]
fn the_prelude_s_impls_do_not_conflict() {
    let check = |extra: Option<&str>, compare: bool| {
        let mut files: Vec<(FileId, Parse)> = std::iter::once(&PRELUDE_FILE)
            .chain(PRELUDE_LIBRARY.iter().filter(|file| !file.names.imports))
            .enumerate()
            .map(|(index, prelude)| {
                let file = FileId::from_index(u32::try_from(index + 1).expect("few files"));
                (file, prelude.parse(file))
            })
            .collect();
        if let Some(extra) = extra {
            let file = FileId::from_index(u32::try_from(files.len() + 1).expect("few files"));
            files.push((file, gcsl2_syntax::parse(file, extra)));
        }
        let mut modules = Modules::new();
        let declarations: Vec<(FileId, &Parse)> =
            files.iter().map(|(file, parse)| (*file, parse)).collect();
        let declarations = Arc::new(prelude_declarations(&declarations));
        let (language, language_parse) = files[0].clone();
        let prelude = modules.add(Unit {
            name: "prelude".into(),
            files: files
                .into_iter()
                .map(|(file, parse)| UnitFile {
                    file,
                    parse,
                    prelude: None,
                })
                .collect(),
            parent: None,
            directory: false,
            declarations: Some(declarations),
            shared: None,
        });
        modules.set_prelude(prelude);
        let file = FileId::from_index(0);
        let unit = modules.add(Unit {
            name: "test".into(),
            files: vec![UnitFile {
                file,
                parse: gcsl2_syntax::parse(file, "1"),
                prelude: None,
            }],
            parent: None,
            directory: false,
            declarations: None,
            shared: None,
        });
        traits::COMPARE_PRELUDE_IMPLS.set(compare);
        let declared = Arc::new(Declared::new(modules, (language, &language_parse)));
        traits::COMPARE_PRELUDE_IMPLS.set(false);
        declared.check_program(unit, file, None).diagnostics
    };
    let diagnostics = check(None, true);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let conflicting = "impl String {\n    fn len(): Int { 0 }\n}\n";
    let diagnostics = check(Some(conflicting), true);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message
                == "two methods `len` apply to some of the same values"),
        "{diagnostics:?}"
    );
    assert!(check(Some(conflicting), false).is_empty());
}

#[cfg(test)]
#[test]
fn unused_bundled_methods_are_declared_without_checking_their_bodies() {
    let file = FileId::from_index(0);
    let prelude_file = FileId::from_index(1);
    let prelude = gcsl2_syntax::parse(prelude_file, PRELUDE);
    assert!(
        prelude.diagnostics().is_empty(),
        "{:?}",
        prelude.diagnostics()
    );
    for (source, expected, recording) in [
        (r#""é""#, 0, false),
        (r#""é".len()"#, 1, false),
        (r#""é"."#, 0, true),
    ] {
        let mut modules = Modules::new();
        let unit = modules.add(Unit {
            name: "test".into(),
            files: vec![UnitFile {
                file,
                parse: gcsl2_syntax::parse(file, source),
                prelude: None,
            }],
            parent: None,
            directory: false,
            declarations: None,
            shared: None,
        });
        let declared = if recording {
            Declared::recording
        } else {
            Declared::new
        };
        let declared = Arc::new(declared(modules, (prelude_file, &prelude)));
        assert!(declared.definitions().is_empty());
        let checked = declared.check_program(unit, file, None);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert_eq!(checked.checked_prelude_methods, expected, "{source}");
    }
}

/// The result of checking.
#[derive(Debug)]
pub struct Checked {
    /// The program, if linking was requested and there were no errors.
    pub program: Option<Program>,
    /// The type of the program's value.
    pub ty: Ty,
    /// The root's type as the runtime keeps it.
    pub root_type: gcsl2_runtime::types::RtType,
    /// The declarations that the host can refer to by name.
    pub host_declarations: Vec<HostDeclaration>,
    /// The problems found.
    pub diagnostics: Vec<Diagnostic>,
    /// Each use of an `extern` declaration written in the code checked,
    /// in the order of where they are, each once: what a host's bindings
    /// are compared with. See [`ExternUse`].
    pub externs: Vec<ExternUse>,
    /// Where the `extern fn` of each operation of the program's table is
    /// declared, its name's place, in the table's order: what a host's
    /// binding of each is found by, since an operation's name does not say
    /// which module declares it. Empty if there is no program.
    pub operations: Vec<Span>,
    /// What checking learned, if what the program declares was made
    /// [`recording`](Declared::recording).
    pub facts: Option<facts::ProgramFacts>,
    #[cfg(test)]
    checked_prelude_methods: usize,
}

/// What a program declares: the language's prelude, and every unit's
/// types, definitions, `impl`s and top-level imports, with what each trait
/// means and the `impl`s indexed by what they give. It is made once, and
/// then shared, read-only, by the computations that check the program's
/// code, on any thread: each starts from it with state of its own, and
/// changes what it reads of it only for itself.
///
/// What it holds is worked out in the order checking always has: the
/// built-in types, the prelude, then the units, in the order given.
pub struct Declared {
    /// Answers whose input units are unchanged since a previous analysis.
    reused: Option<reuse::Reused>,
    standard_host_only: bool,
    command_debug: bool,
    /// Whether no program is linked from it: see [`Declared::set_unlinked`].
    unlinked: bool,
    /// The program's definitions' callees and the groups they make, once
    /// found: see [`Declared::find_call_graph`].
    graph: Option<Arc<CallGraph>>,
    /// The language's prelude's file, which a computation over it starts
    /// in, whatever file a request starts in.
    file: FileId,
    files: Arc<HashMap<FileId, Parse>>,
    syntax_errors: layered::Fixed<HashMap<FileId, Vec<gcsl2_diagnostics::TextRange>>>,
    modules: Arc<Modules>,
    units: Arc<Vec<module::UnitState>>,
    /// Dependencies of individual statements, only for cyclic units.
    split: module::SplitIndex,
    /// Unsubstituted signatures used to complete bundled methods.
    completion_methods: function::CompletionMethods,
    imported: Arc<std::collections::BTreeMap<BindingId, module::Imported>>,
    unit_imports: layered::Fixed<HashMap<Span, Vec<BindingId>>>,
    type_units: layered::Fixed<HashMap<ty::DeclId, UnitId>>,
    file_imports: layered::Fixed<HashMap<FileId, HashSet<UnitId>>>,
    sealed: layered::Fixed<HashMap<ty::DeclId, Option<UnitId>>>,
    file_preludes: layered::Fixed<HashMap<FileId, UnitId>>,
    builder: ProgramBuilder,
    diagnostics: Vec<Diagnostic>,
    scopes: Vec<block::Scope>,
    bindings: Arc<Vec<block::BindingInfo>>,
    next_seq: u64,
    reads: Arc<HashMap<Span, Read>>,
    defs: Arc<Vec<function::Def>>,
    def_at: Arc<HashMap<Span, function::DefId>>,
    /// The meanings of the types declared, forgotten when this is dropped.
    _meanings: ty::Meanings,
    declared_at: Arc<HashMap<ty::DeclId, named::Declared>>,
    implicit_members: Arc<HashMap<ty::DeclId, Arc<ty::TypeDef>>>,
    rt_defs: Arc<HashMap<ty::DeclId, typevalue::RuntimeDef>>,
    too_deep: bool,
    traits: Arc<HashMap<ty::DeclId, traits::TraitInfo>>,
    trait_order: Vec<ty::DeclId>,
    impls: layered::Fixed<Vec<traits::ImplInfo>>,
    methods: layered::Fixed<HashMap<Arc<str>, Vec<traits::Candidate>>>,
    method_index: layered::Fixed<HashMap<Arc<str>, traits::MethodIndex>>,
    statics: layered::Fixed<HashMap<Arc<str>, Vec<usize>>>,
    enum_traits: layered::Fixed<HashMap<ty::DeclId, Arc<ty::NamedTy>>>,
    prelude: layered::Fixed<traits::Prelude>,
    file_scope: usize,
    root_depth: usize,
    prelude_span: Span,
    body_kinds: Vec<Option<failure::BodyKind>>,
    body_fails: Vec<failure::BodyFails>,
    /// The uses of `extern` declarations in what it declares, such as an
    /// `extern type` named in a type declaration's meaning.
    extern_uses: Arc<Vec<ExternUse>>,
    /// What declaring the program learned, if every computation over it
    /// records what it learns: see [`Declared::recording`].
    facts: Option<Arc<facts::Facts>>,
}

impl Declared {
    /// Declares `modules`, every file of which sees the language's
    /// prelude: `prelude` is the file [`PRELUDE`] is in, and the tree parsed
    /// from it, which the language needs, for `Error` and its members,
    /// `ToString` and the rest. What it declares depends on the program
    /// alone, not on which file a request starts in.
    pub fn new(modules: Modules, prelude: (FileId, &Parse)) -> Self {
        Checker::start(modules, prelude, false).into_declared()
    }

    /// Finds the program's definitions' callees ([`callees`]) and the
    /// strongly connected components they make, each of more than one
    /// definition: the groups that are checked together
    /// ([`check_group`]). Once, where the program is declared, before
    /// anything is checked, so that each definition's computation reads
    /// them rather than asking for them.
    ///
    /// The callees are found from syntax, and can list one a definition
    /// does not use, as one whose name a local hides: such a definition is
    /// then checked with a group it need not be in, which changes nothing
    /// of what its answer says, since what each throws follows the calls
    /// checking finds. Calls the callees leave out, as a method of a name
    /// many `impl`s give, can still make a cycle of computations, which
    /// recovers with no answer, as before groups.
    ///
    /// [`callees`]: Self::callees
    /// [`check_group`]: Self::check_group
    pub fn find_call_graph(&mut self) {
        let definitions = self.definitions();
        let mut callees: Vec<Option<Arc<[Definition]>>> = vec![None; self.defs.len()];
        let mut place = vec![usize::MAX; self.defs.len()];
        for (at, definition) in definitions.iter().enumerate() {
            place[definition.0] = at;
        }
        let mut units: Vec<Option<Arc<[UnitId]>>> = vec![None; self.defs.len()];
        let mut by_unit: HashMap<UnitId, Vec<Definition>> = HashMap::new();
        let mut edges = Vec::with_capacity(definitions.len());
        for definition in &definitions {
            let (found, read) = self.callees_and_units(*definition);
            let found: Arc<[Definition]> = found.into();
            units[definition.0] = Some(read.into());
            if let Some(unit) = self.defs[definition.0].unit() {
                by_unit.entry(unit).or_default().push(*definition);
            }
            edges.push(
                found
                    .iter()
                    .map(|callee| place[callee.0])
                    .filter(|at| *at != usize::MAX)
                    .collect::<Vec<usize>>(),
            );
            callees[definition.0] = Some(found);
        }
        let mut groups = HashMap::new();
        for component in strongly_connected(&edges) {
            if component.len() < 2 {
                continue;
            }
            let mut members: Vec<Definition> =
                component.into_iter().map(|at| definitions[at]).collect();
            members.sort_unstable();
            let members: Arc<[Definition]> = members.into();
            for member in members.iter() {
                groups.insert(*member, Arc::clone(&members));
            }
        }
        self.graph = Some(Arc::new(CallGraph {
            callees,
            units,
            by_unit,
            reached: (0..self.units.len())
                .map(|_| std::sync::OnceLock::new())
                .collect(),
            groups,
        }));
    }

    /// The other units that checking unit `unit`'s statements may read a
    /// field of: those the statements read ([`units_read`]), and those the
    /// bodies of its definitions read, and of the definitions those call,
    /// and so on. A run takes a unit's statements from their answer if one
    /// of these is being checked: see `Checker::meets_checking`.
    ///
    /// [`units_read`]: Self::units_read
    pub fn units_reached(&self, unit: UnitId) -> Arc<[UnitId]> {
        let Some(graph) = self.graph.as_ref() else {
            return self.units_read(unit).into();
        };
        match graph.reached.get(unit.index()) {
            Some(cell) => Arc::clone(cell.get_or_init(|| self.find_units_reached(graph, unit))),
            None => self.find_units_reached(graph, unit),
        }
    }

    /// What [`units_reached`](Self::units_reached) gives, found.
    fn find_units_reached(&self, graph: &CallGraph, unit: UnitId) -> Arc<[UnitId]> {
        let mut found = self.units_read(unit);
        let mut next: Vec<Definition> = graph.by_unit.get(&unit).cloned().unwrap_or_default();
        let mut seen: std::collections::HashSet<Definition> = next.iter().copied().collect();
        while let Some(definition) = next.pop() {
            if let Some(Some(read)) = graph.units.get(definition.0) {
                for &other in read.iter() {
                    if other != unit && !found.contains(&other) {
                        found.push(other);
                    }
                }
            }
            for &callee in self.callees_of(definition).iter() {
                if seen.insert(callee) {
                    next.push(callee);
                }
            }
        }
        found.into()
    }

    /// The other top-level definitions `definition` may use, as
    /// [`callees`](Self::callees) finds them: found once, for the
    /// program's own, by [`find_call_graph`](Self::find_call_graph).
    pub fn callees_of(&self, definition: Definition) -> Arc<[Definition]> {
        self.graph
            .as_ref()
            .and_then(|graph| graph.callees.get(definition.0)?.clone())
            .unwrap_or_else(|| self.callees(definition).into())
    }

    /// The members of the group `definition` is in, the least first, in
    /// the order they are declared, if it is in one: see
    /// [`find_call_graph`](Self::find_call_graph).
    pub fn group_of(&self, definition: Definition) -> Option<Arc<[Definition]>> {
        self.graph.as_ref()?.groups.get(&definition).cloned()
    }

    /// Omit executable fragments and final linking for a request that
    /// only checks a file or a whole module. Entry-file checks still
    /// compute the file's type, diagnostics and any requested facts.
    pub fn set_unlinked(&mut self) {
        self.unlinked = true;
    }

    /// Declares a program that will only call the standard host. Ordinary
    /// language checks and lowering are kept, along with the declarations
    /// the standard host can bind. No host can call a language callable
    /// through the resulting parameter metadata.
    pub fn for_standard_host(modules: Modules, prelude: (FileId, &Parse)) -> Self {
        let mut declared = Self::new(modules, prelude);
        declared.standard_host_only = true;
        declared
    }

    /// Link a separate formatter for the command's completed result.
    #[doc(hidden)]
    pub fn enable_command_debug(&mut self) {
        self.command_debug = true;
    }

    /// Declares `modules` as [`Declared::new`] does, recording what it
    /// learns, as every computation over it then does, for tools: see
    /// [`facts`]. What is checked, and what is reported, is the same.
    pub fn recording(modules: Modules, prelude: (FileId, &Parse)) -> Self {
        let mut checker = Checker::start(modules, prelude, true);
        let facts = checker
            .finish_facts(facts::Computation::Declarations)
            .map(Arc::new);
        let mut declared = checker.into_declared();
        declared.facts = facts;
        declared
    }

    /// Checks every unit of `units`, as [`Declared::check_units`] does,
    /// and gives what checking learned besides, if this was made
    /// [`recording`](Declared::recording).
    pub fn analyze_units(
        self: &Arc<Self>,
        units: &[UnitId],
        answers: Option<&dyn Answers>,
    ) -> (Vec<Diagnostic>, Option<facts::ProgramFacts>) {
        let mut checker = Checker::over(self, None, false);
        checker.answers = answers;
        checker.check_units(units)
    }

    /// Checks the program, whose value is that of `file`, a file of unit
    /// `entry`, and lowers it unless [`Self::set_unlinked`] was called. Each
    /// top-level definition that `answers` has an answer for is taken from
    /// it, not checked again, and its body is linked into the program; one
    /// it has none for is checked here: see [`Answers`].
    ///
    /// A file is a block: its value is an object of the fields it declares,
    /// unless it declares none and ends in an expression, whose value it is.
    ///
    /// The trees may hold syntax errors. They are not reported again: they
    /// only produce [`Ty::Error`] here. A block with a syntax error in it
    /// may have lost the code that uses or changes its bindings, so its
    /// bindings are not reported as unused or unchanged.
    pub fn check_program(
        self: &Arc<Self>,
        entry: UnitId,
        file: FileId,
        answers: Option<&dyn Answers>,
    ) -> Checked {
        let mut checker = Checker::over(self, Some(file), false);
        checker.answers = answers;
        checker.check_program(entry, file)
    }

    /// Checks every unit of `units` as one program, and gives the problems
    /// found: for checking a whole module, which no one file runs. No
    /// file's own value is made, and no program is linked. Each top-level
    /// definition `answers` has an answer for is taken from it.
    ///
    /// The units are checked in the order given, each, as for a file run,
    /// with the units it reads checked where it first reads them, so the
    /// diagnostics are those of one program that reads every unit given.
    pub fn check_units(
        self: &Arc<Self>,
        units: &[UnitId],
        answers: Option<&dyn Answers>,
    ) -> Vec<Diagnostic> {
        let mut checker = Checker::over(self, None, false);
        checker.answers = answers;
        checker.check_units(units).0
    }

    /// The program's top-level definitions, each declared at a unit's top
    /// level, with methods of the `impl`s and traits written there, in the
    /// order they were declared: those [`check_definition`] can check. Not
    /// the library's, the prelude's and the standard modules', which are
    /// checked only when something uses them: see [`all_definitions`].
    ///
    /// [`check_definition`]: Self::check_definition
    /// [`all_definitions`]: Self::all_definitions
    pub fn definitions(&self) -> Vec<Definition> {
        self.defs
            .iter()
            .enumerate()
            .filter(|(_, def)| {
                def.unit()
                    .is_some_and(|unit| !self.modules.is_library(unit))
            })
            .map(|(index, _)| Definition(index))
            .collect()
    }

    /// Every top-level definition, the program's own, as [`definitions`]
    /// lists them, and the library's: the prelude's and the standard
    /// modules', which are checked only when something uses them.
    ///
    /// [`definitions`]: Self::definitions
    pub fn all_definitions(&self) -> Vec<Definition> {
        self.defs
            .iter()
            .enumerate()
            .filter(|(_, def)| def.is_top_level())
            .map(|(index, _)| Definition(index))
            .collect()
    }

    /// Where `definition`'s name, or its `fn` if it has none, is written.
    pub fn definition_span(&self, definition: Definition) -> Span {
        let def = &self.defs[definition.0];
        self.bindings[def.binding().0].name_span
    }

    /// Checks top-level `definition` alone, from what the program declares,
    /// with state of its own: its signature, its body and the definitions
    /// inside it, as checking the program would check it. A computation
    /// that does this can run on any thread, at the same time as others.
    ///
    /// Each other top-level definition it uses is taken from `answers`, as
    /// a computation that checks the program takes it, but without what
    /// is reported in it, which is that one's: so a definition is checked
    /// once, however many use it. One that `answers` has no answer for is
    /// checked in this computation, and what is reported in it is that
    /// one's too. Without `answers`, every one is.
    ///
    /// Its body is built in a fragment of its own, built apart, whose root
    /// holds a function of it, with the bodies of what it uses that the
    /// program declares and that it checked itself; what it took from an
    /// answer it reads through a global, which the answer lists: see
    /// [`CheckedDefinition`]. A computation that checks the program takes
    /// the answer rather than checking it again, and links the fragment
    /// into its program. See [`Answers`] and [`Declared::check_program`].
    ///
    /// `Ok(None)` if it cannot be checked alone yet:
    ///
    /// - if it reads a field of its own unit, which it reads as it is where
    ///   it is declared, which only checking its unit's statements gives; a
    ///   field of another unit it reads at its last value, from the answer
    ///   for that unit's statements ([`Answers::unit`]), unless they have
    ///   none, or it needs that unit's object;
    /// - if it needs the inferred result of a definition that needs its,
    ///   which is reported in whichever of them is checked second, so in
    ///   another one depending on where checking starts;
    /// - if checking a definition it checked itself went deeper than
    ///   checking allows, which depends on where that one is checked from.
    ///
    /// # Errors
    ///
    /// [`Stopped`] if `answers` stopped giving answers, so that this
    /// computation gave up.
    pub fn check_definition(
        self: &Arc<Self>,
        definition: Definition,
        answers: Option<&dyn Answers>,
    ) -> Result<Option<CheckedDefinition>, Stopped> {
        Ok(self
            .answer_definitions(&[definition], answers)?
            .map(|mut answers| answers.pop().expect("one answer for one definition")))
    }

    /// Checks `members`, top-level definitions that use each other, a
    /// strongly connected component of their callees, in one computation,
    /// as [`check_definition`](Self::check_definition) checks one: each in
    /// the order given, which is the order they are declared, the first
    /// checking those of the others it uses inside itself, as checking in
    /// place does. So what each throws is the fixed point of the group, and
    /// a diagnostic that depends on which of them is checked first, as
    /// recursion through inferred results does, is reported where the
    /// first declared puts it. Each other definition they use is taken from
    /// `answers`.
    ///
    /// One answer for each member, in the order given, each with its own
    /// diagnostics, all with one fragment, whose root holds a function of
    /// each; `Ok(None)` if they cannot be checked alone, as for
    /// [`check_definition`](Self::check_definition).
    ///
    /// # Errors
    ///
    /// [`Stopped`] if `answers` stopped giving answers.
    pub fn check_group(
        self: &Arc<Self>,
        members: &[Definition],
        answers: Option<&dyn Answers>,
    ) -> Result<Option<Vec<CheckedDefinition>>, Stopped> {
        self.answer_definitions(members, answers)
    }

    /// Checks `members` in one computation: see
    /// [`check_group`](Self::check_group).
    fn answer_definitions(
        self: &Arc<Self>,
        members: &[Definition],
        answers: Option<&dyn Answers>,
    ) -> Result<Option<Vec<CheckedDefinition>>, Stopped> {
        let mut checker = Checker::over(self, None, true);
        checker.answers = answers;
        let ids: Vec<function::DefId> = members
            .iter()
            .map(|definition| function::DefId(definition.0))
            .collect();
        if ids.len() > 1 {
            checker.group.clone_from(&ids);
        }
        for &id in &ids {
            // Never from its own answer, nor from its group's: one checked
            // already, inside another, is not checked again.
            if matches!(checker.defs[id.0].state, function::DefState::Unchecked) {
                checker.check_definition(id);
            }
            if checker.stopped {
                return Err(Stopped);
            }
        }
        if checker.unanswerable {
            return Ok(None);
        }
        // What it learned, as it reports what it found: its own, given
        // with the first of a group, which a program takes with the rest.
        let facts = checker
            .finish_facts(facts::Computation::Definitions(&ids))
            .map(Arc::new);
        // Its fragment's root holds a function of each body, which captures
        // nothing: it reads no slot of its unit's.
        let mut root = None;
        let results: Vec<_> = ids
            .iter()
            .map(|&id| match checker.defs[id.0].state.clone() {
                function::DefState::Checked {
                    body: function::DefBody::Built(body),
                    ty,
                } => {
                    let name = checker.def_name(id);
                    let span = checker.scopes.bindings[checker.defs[id.0].binding().0].name_span;
                    let node = checker.builder.add(
                        NodeKind::Closure {
                            body,
                            up: 0,
                            name,
                            this: None,
                        },
                        span,
                    );
                    root = Some(node);
                    (Ok(ty), Some(checker.builder.slot(node)))
                }
                function::DefState::Failed { ty } => (Err(ty), None),
                state => unreachable!("a definition checked alone is checked, not {state:?}"),
            })
            .collect();
        // What each of its globals reads, in the order they were made,
        // which is their order in its part.
        let links: Vec<Link> = if root.is_some() {
            checker.answer_links()
        } else {
            Vec::new()
        };
        // An unlinked file check must take the same answers a run can
        // link, and check the same failure message dispatch.
        let builds_apart = self.unlinked && root.is_some() && checker.builder.builds_apart();
        let needs_message = checker.builder.needs_message();
        let part = root
            .filter(|_| !self.unlinked)
            .and_then(|node| std::mem::take(&mut checker.builder).finish_apart(node));
        let part = part.map(Arc::new);
        let tables = checker.take_tables(part.as_deref());
        // What this computation changed of the program's bindings that
        // says how they are used, which checking the program needs.
        let flags: Vec<_> = checker
            .scopes
            .bindings
            .changed()
            .map(|(index, binding)| {
                (
                    BindingId(index),
                    binding.read,
                    binding.assigned,
                    binding.current.read,
                )
            })
            .collect();
        let mut checked = std::mem::take(&mut checker.checked_top_level);
        if let [only] = ids.as_slice() {
            checked.retain(|dependency| dependency.id != *only);
        }
        let excused: Vec<Span> = checker.excused.iter().copied().collect();
        let mut reported = vec![reports::Saved::default(); ids.len()];
        for report in checker.diagnostics.take() {
            let Some(at) = ids.iter().position(|id| Some(*id) == report.owner) else {
                continue;
            };
            reported[at].push(report);
        }
        let mut mentions: Vec<((FileId, FileId), Span)> =
            std::mem::take(&mut checker.mentions).into_iter().collect();
        mentions.sort_by_key(|((from, to), _)| (from.index(), to.index()));
        let computation = Arc::new(DefinitionCheck {
            builds_apart: builds_apart || part.is_some(),
            needs_message,
            links,
            tables,
            mentions,
            flags,
            excused,
            checked,
            _meanings: std::mem::take(&mut checker.type_defs),
        });
        let mut facts = Some(facts);
        let answers = ids
            .iter()
            .zip(results)
            .zip(reported)
            .map(|((&id, (result, slot)), reports)| {
                let ty = checker.defs[id.0].checked_type();
                let lambda = ty
                    .as_ref()
                    .is_some_and(|ty| Ty::Function(ty.clone()).mentions_lambda());
                let body = slot
                    .zip(part.clone())
                    .map(|(slot, part)| Body { slot, part });
                CheckedDefinition {
                    ty: ty.map(|ty| checker.def_value_ty(id, &ty)),
                    diagnostics: reports.diagnostics,
                    result,
                    body,
                    computation: computation.clone(),
                    externs: checker.extern_uses_of(Some(id)),
                    reads: checker.defs[id.0].reads.clone(),
                    kind: checker.defs[id.0].kind.clone(),
                    once: reports.once.into_boxed_slice(),
                    defer: ids.len() == 1
                        && self.defs[id.0]
                            .unit()
                            .is_some_and(|unit| !self.modules.is_library(unit))
                        && !computation
                            .links
                            .iter()
                            .any(|link| matches!(link, Link::Field { .. })),
                    lambda,
                    facts: facts.take().flatten(),
                    defaults: checker.property_defaults.get(&id).cloned(),
                }
            })
            .collect();
        Ok(Some(answers))
    }
}

impl Declared {
    /// Checks unit `unit`'s top-level statements alone, from what the
    /// program declares, with state of its own, as checking the program
    /// checks them where it first reads the unit, and gives what that
    /// leaves: see [`CheckedUnit`]. A computation that checks the program
    /// takes it rather than checking the unit again. Each top-level
    /// definition the statements use is taken from `answers`.
    ///
    /// `Ok(None)` if it cannot be checked alone yet: if its statements read
    /// a name another unit's statements make; if they check a definition
    /// that cannot be checked alone, as [`check_definition`] says; or if the
    /// program records what checking learns, for tools, which checks every
    /// unit where it is read.
    ///
    /// [`check_definition`]: Self::check_definition
    ///
    /// # Errors
    ///
    /// [`Stopped`] if `answers` stopped giving answers.
    pub fn check_unit_statements(
        self: &Arc<Self>,
        unit: UnitId,
        answers: Option<&dyn Answers>,
    ) -> Result<Option<CheckedUnit>, Stopped> {
        if self.facts.is_some() || self.modules.prelude() == Some(unit) {
            return Ok(None);
        }
        let mut checker = Checker::over(self, None, true);
        checker.answers = answers;
        // Its fragment is the computation's own, built apart.
        checker.units[unit.index()].root = gcsl2_runtime::ir::BodyId::ROOT;
        checker.answering_unit = Some(unit);
        checker.check_unit(unit);
        if checker.stopped {
            return Err(Stopped);
        }
        if checker.unanswerable {
            return Ok(None);
        }
        let scope = checker.units[unit.index()]
            .scope
            .clone()
            .expect("a unit's scope is kept once it is checked");
        if !checker.captures_still_visible(&scope) {
            return Ok(None);
        }
        let guards = checker.units[unit.index()].guards.clone();
        let exports = checker.units[unit.index()].exports.clone();
        let answer = Self::unit_answer(&mut checker, unit, None, scope, guards, exports);
        drop(checker);
        Ok(answer)
    }

    /// Checks statement `index` of unit `unit` alone, as checking the
    /// unit's statements would check it, from what the program declares and
    /// from the answers for the earlier statements of the unit whose
    /// bindings it reads, and gives what it adds to them: see
    /// [`CheckedUnit`]. For a unit whose statements need another unit's
    /// where no value needs itself: see [`UnitAnswer::Split`].
    ///
    /// `Ok(None)` if it cannot be checked alone: as for
    /// [`check_unit_statements`](Self::check_unit_statements), if an
    /// earlier statement it reads has no answer, or if what it reads of the
    /// others could depend on where it is checked, as a name changed by a
    /// statement does: see `Checker::statement_needs`.
    ///
    /// # Errors
    ///
    /// [`Stopped`] if `answers` stopped giving answers.
    pub fn check_statement(
        self: &Arc<Self>,
        unit: UnitId,
        index: usize,
        answers: Option<&dyn Answers>,
    ) -> Result<Option<CheckedUnit>, Stopped> {
        if self.facts.is_some() {
            return Ok(None);
        }
        let mut checker = Checker::over(self, None, true);
        checker.answers = answers;
        let Some(needs) = checker.statement_needs(unit, index) else {
            return Ok(None);
        };
        checker.units[unit.index()].root = gcsl2_runtime::ir::BodyId::ROOT;
        checker.answering_unit = Some(unit);
        checker.units[unit.index()].progress = module::Progress::Checking;
        let suspended = checker.suspend(unit);
        let entered = checker.enter_chain(unit);
        checker.file_scope = checker.scopes.scopes.len() - 1;
        // What it reads of the statements before it.
        for (_, at) in &needs {
            let answer = match answers.map(|answers| answers.statement(unit, *at)) {
                Some(Ok(Some(answer))) => answer,
                Some(Err(Stopped)) => return Err(Stopped),
                _ => return Ok(None),
            };
            checker.take_answer_here(unit, &answer, true);
        }
        let before = checker
            .scopes
            .scopes
            .last()
            .expect("the unit's chain is entered")
            .clone();
        let guards = checker.statement_guards(unit, index);
        let added = checker
            .scopes
            .scopes
            .last()
            .expect("the unit's chain is entered")
            .added_since(&before);
        checker.leave_chain(entered);
        checker.resume(suspended);
        if checker.stopped {
            return Err(Stopped);
        }
        let Some(added) = added else {
            return Ok(None);
        };
        if checker.unanswerable {
            return Ok(None);
        }
        let exports = checker.units[unit.index()].exports.clone();
        Ok(Self::unit_answer(
            &mut checker,
            unit,
            Some(u32::try_from(index).expect("fewer than 2 ** 32 statements")),
            added,
            guards,
            exports,
        ))
    }

    /// How many top-level statements unit `unit` has.
    pub fn statement_count(&self, unit: UnitId) -> usize {
        self.units[unit.index()].declarations.order.len()
    }

    /// What `checker`, which checked unit `unit`'s statements, or, if
    /// `statement` is given, that one of them alone, leaves for a program
    /// to take: see [`CheckedUnit`]. `scope` is what they made of the
    /// unit's scope, `guards` and `exports` the unit's.
    fn unit_answer(
        checker: &mut Checker<'_>,
        unit: UnitId,
        statement: Option<u32>,
        scope: block::Scope,
        guards: Vec<SlotAt>,
        exports: Vec<BindingId>,
    ) -> Option<CheckedUnit> {
        let declared = Arc::clone(
            checker
                ._declared
                .as_ref()
                .expect("an answering computation is over what is declared"),
        );
        let threshold = declared.bindings.len();
        // Its own bindings, and those of the program's its statements gave a
        // value, as a definition's is given one where its statement is.
        let changed: std::collections::HashSet<usize> = checker
            .scopes
            .bindings
            .changed()
            .map(|(index, _)| index)
            .collect();
        let bindings: Vec<(BindingId, block::BindingInfo)> = scope
            .bindings()
            .into_iter()
            .filter(|id| id.0 >= threshold || changed.contains(&id.0))
            .map(|id| (id, checker.scopes.bindings[id.0].clone()))
            .collect();
        let constants: Vec<(BindingId, properties::Constant)> = bindings
            .iter()
            .filter_map(|(id, _)| Some((*id, checker.constants.get(id)?.clone())))
            .collect();
        if scope.mentions_lambda()
            || bindings.iter().any(|(_, info)| {
                info.declared.mentions_lambda() || info.current.ty.mentions_lambda()
            })
        {
            // Step 11 of `docs/design/checker-on-the-engine.md`: its
            // instances only this computation can check.
            return None;
        }
        let files: Vec<FileId> = declared
            .modules
            .unit(unit)
            .files
            .iter()
            .map(|file| file.file)
            .collect();
        let mut lines: Vec<(FileId, steps::FileLine)> = checker
            .file_lines
            .iter()
            .filter(|(file, _)| files.contains(file))
            .map(|(file, line)| (*file, line.clone()))
            .collect();
        lines.sort_by_key(|(file, _)| file.index());
        // Every root slot the program reads, each once.
        let mut held: Vec<SlotAt> = scope.slots();
        held.extend(bindings.iter().filter_map(|(_, info)| info.current.slot));
        held.extend(guards.iter().copied());
        held.extend(
            lines
                .iter()
                .flat_map(|(_, line)| line.slots.iter().copied()),
        );
        let mut slots: Vec<(Slot, bool, bool)> = Vec::new();
        // A binding, a guard and a file line can all hold the same slot.
        // Keep first-use order without scanning every earlier slot for
        // each field of a large unit.
        let mut seen = (held.len() > 32).then(|| HashSet::with_capacity(held.len()));
        for slot in held {
            debug_assert_eq!(
                slot.body,
                gcsl2_runtime::ir::BodyId::ROOT,
                "what a unit's statements leave is of its root"
            );
            let first = match &mut seen {
                Some(seen) => seen.insert(slot.slot),
                None => !slots.iter().any(|(other, ..)| *other == slot.slot),
            };
            if first {
                let fails = checker.builder.slot_fails(slot.body, slot.slot);
                let step = checker.builder.slot_is_step(slot.body, slot.slot);
                slots.push((slot.slot, fails, step));
            }
        }
        // What each of its globals reads, in the order made.
        let links: Vec<Link> = checker.answer_links();
        let needs_message = checker.builder.needs_message();
        let part = if slots.is_empty() || declared.unlinked {
            None
        } else {
            let root = checker.builder.add(
                NodeKind::Const(gcsl2_runtime::Value::None),
                Span::new(
                    files.first().copied().unwrap_or(declared.file),
                    Default::default(),
                ),
            );
            std::mem::take(&mut checker.builder)
                .finish_apart(root)
                .map(Arc::new)
        };
        let tables = checker.take_tables(part.as_deref());
        let flags = checker
            .scopes
            .bindings
            .changed()
            .filter(|(index, _)| *index < threshold)
            .map(|(index, binding)| {
                (
                    BindingId(index),
                    binding.read,
                    binding.assigned,
                    binding.current.read,
                )
            })
            .collect();
        let externs = checker.extern_uses[declared.extern_uses.len()..]
            .iter()
            .filter(|(definition, _)| definition.is_none())
            .map(|(_, found)| found.clone())
            .collect();
        let mut mentions: Vec<((FileId, FileId), Span)> =
            std::mem::take(&mut checker.mentions).into_iter().collect();
        mentions.sort_by_key(|((from, to), _)| (from.index(), to.index()));
        // A definition this computation checked in place, having no answer
        // of its own, and found wrong: the program would check it again
        // where it takes this answer, once the unit's bindings are all
        // made, which can find otherwise, as when a value of the unit needs
        // itself through the definition. So the statements are checked in
        // place, where what is wrong in it is found where it is here.
        let mut reports = reports::Saved::default();
        for report in checker.diagnostics.take() {
            if report.owner.is_some() {
                return None;
            }
            reports.push(report);
        }
        Some(CheckedUnit {
            unit,
            statement,
            needs_message,
            diagnostics: reports.diagnostics,
            once: reports.once.into_boxed_slice(),
            part,
            links,
            tables,
            scope,
            bindings,
            constants,
            threshold,
            slots,
            guards,
            exports,
            lines,
            externs,
            mentions,
            flags,
            excused: checker.excused.iter().copied().collect(),
            checked: checker
                .checked_top_level
                .drain(..)
                .map(|dep| dep.id)
                .collect(),
            reached: std::mem::take(&mut checker.reached),
            _meanings: Arc::new(std::mem::take(&mut checker.type_defs)),
        })
    }
}

/// A unit's top-level statements, checked alone: what checking them where
/// the program first reads the unit leaves, which a computation that
/// checks the program takes rather than checking them again. See
/// [`Declared::check_unit_statements`].
pub struct CheckedUnit {
    /// The unit.
    unit: UnitId,
    /// The statement checked alone, by its place among the unit's, if one
    /// was: then the rest of what it holds is what that statement added to
    /// what the statements before it made. See
    /// [`Declared::check_statement`].
    statement: Option<u32>,
    /// The problems found in its statements, in the order found, without
    /// those of the definitions they checked, which are those definitions'.
    pub diagnostics: Vec<Diagnostic>,
    /// Which of them a program reports once, by diagnostic index.
    once: Box<[(usize, reports::Once)]>,
    /// Its code, a fragment whose root's slots are its top-level values,
    /// guards and steps; none if no slot is read.
    part: Option<Arc<gcsl2_runtime::ir::Part>>,
    /// Whether the unit needs error message dispatch, even when its
    /// executable fragment was omitted.
    needs_message: bool,
    /// What each of its part's globals reads.
    links: Vec<Link>,
    /// Metadata for linking the unit's fragment, only if it uses tables.
    tables: Option<Box<Tables>>,
    /// Its scope, as checking left it, its bindings numbered in the
    /// computation: those from `threshold` on are its own. `bindings` holds
    /// those, and those of the program's that its statements changed.
    scope: block::Scope,
    bindings: Vec<(BindingId, block::BindingInfo)>,
    /// The values of those of `bindings` whose values are constants: see
    /// [`properties`](crate::properties).
    constants: Vec<(BindingId, properties::Constant)>,
    threshold: usize,
    /// Each slot of its part's root that its scope, guards or lines hold,
    /// with whether it can fail and whether it is a step.
    slots: Vec<(Slot, bool, bool)>,
    guards: Vec<SlotAt>,
    exports: Vec<BindingId>,
    /// Each of its files' main lines: see [`steps`].
    lines: Vec<(FileId, steps::FileLine)>,
    externs: Vec<ExternUse>,
    mentions: Vec<((FileId, FileId), Span)>,
    /// How its statements used the program's bindings.
    flags: Vec<(BindingId, bool, bool, bool)>,
    excused: Vec<Span>,
    /// The top-level definitions its computation checked, which a program
    /// that takes it takes, or checks, too.
    checked: Vec<function::DefId>,
    /// The units whose statements checking it in place would have checked,
    /// which a program that takes it checks too.
    reached: Vec<UnitId>,
    _meanings: Arc<ty::Meanings>,
}

impl std::fmt::Debug for CheckedUnit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedUnit")
            .field("diagnostics", &self.diagnostics)
            .finish_non_exhaustive()
    }
}

/// Where a computation finds the answers for a program's top-level
/// definitions, each checked alone, so that it takes them rather than
/// checking them again: a computation that checks the program, or one
/// that checks a definition alone, for the definitions it uses. See
/// [`Declared::check_program`] and [`Declared::check_definition`].
pub trait Answers {
    /// The answer for `definition`, if it has one: `None` if it cannot be
    /// checked alone, which the computation then checks itself.
    ///
    /// # Errors
    ///
    /// [`Stopped`] if the computation that asks must give up, as one that
    /// would go beyond the engine's depth budget must: it then checks no
    /// more definitions, and gives no answer.
    fn answer(&self, definition: Definition) -> Result<Option<Arc<CheckedDefinition>>, Stopped>;

    /// The answer for unit `unit`'s top-level statements, if it has one:
    /// `None` if they cannot be checked alone, which the computation then
    /// checks itself. See [`Declared::check_unit_statements`].
    ///
    /// # Errors
    ///
    /// [`Stopped`], as for [`answer`](Self::answer).
    fn unit(&self, unit: UnitId) -> Result<UnitAnswer, Stopped> {
        let _ = unit;
        Ok(UnitAnswer::None)
    }

    /// The answer for statement `index` of unit `unit`, checked alone, if it
    /// has one: asked for only of a unit whose answer is
    /// [`UnitAnswer::Split`]. See [`Declared::check_statement`].
    ///
    /// # Errors
    ///
    /// [`Stopped`], as for [`answer`](Self::answer).
    fn statement(&self, unit: UnitId, index: usize) -> Result<Option<Arc<CheckedUnit>>, Stopped> {
        let _ = (unit, index);
        Ok(None)
    }

    /// Whether a computation that checks the program takes every unit's
    /// statements from their answers, as a check of a whole module does,
    /// which asks for them as jobs; otherwise, as a run does, it checks
    /// them in place, and asks for a unit's answer only where checking it
    /// in place would meet a unit being checked that it reads, which may
    /// need it in turn. See `Checker::check_unit`.
    fn units_first(&self) -> bool {
        false
    }
}

/// What a computation finds for a unit's statements: see
/// [`Answers::unit`].
#[derive(Clone, Debug)]
pub enum UnitAnswer {
    /// Checked alone, together.
    Checked(Arc<CheckedUnit>),
    /// Checked one at a time, each alone: they and another unit's need each
    /// other, though no value need itself, so that a field of the unit is
    /// read from the answer for the statement that binds it.
    Split,
    /// Not checked alone: the computation checks them itself.
    None,
}

/// The program's definitions' callees and groups: see
/// [`Declared::find_call_graph`].
struct CallGraph {
    /// Each definition's callees, by its place among the program's
    /// definitions: none for one of the library's.
    callees: Vec<Option<Arc<[Definition]>>>,
    /// The units whose fields each definition's body may read, as its
    /// callees are kept: see [`Declared::units_reached`].
    units: Vec<Option<Arc<[UnitId]>>>,
    /// Each unit's own top-level definitions.
    by_unit: HashMap<UnitId, Vec<Definition>>,
    /// What [`Declared::units_reached`] gives for each unit, by its index,
    /// once asked.
    reached: Vec<std::sync::OnceLock<Arc<[UnitId]>>>,
    /// The members of each group, by member.
    groups: HashMap<Definition, Arc<[Definition]>>,
}

/// The strongly connected components of the graph whose node `n` has an
/// edge to each node of `edges[n]`, by Tarjan's algorithm, without
/// recursion, so that a long chain of calls takes no stack.
fn strongly_connected(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let count = edges.len();
    let mut order = vec![UNSEEN; count];
    let mut low = vec![0; count];
    let mut on_stack = vec![false; count];
    let mut stack = Vec::new();
    let mut components = Vec::new();
    let mut next = 0;
    for start in 0..count {
        if order[start] != UNSEEN {
            continue;
        }
        // Each frame is a node and how many of its edges are followed.
        let mut frames = vec![(start, 0)];
        order[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&mut (node, ref mut followed)) = frames.last_mut() {
            if let Some(&to) = edges[node].get(*followed) {
                *followed += 1;
                if order[to] == UNSEEN {
                    order[to] = next;
                    low[to] = next;
                    next += 1;
                    stack.push(to);
                    on_stack[to] = true;
                    frames.push((to, 0));
                } else if on_stack[to] {
                    low[node] = low[node].min(order[to]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let mut component = Vec::new();
                loop {
                    let member = stack.pop().expect("a component's root is on the stack");
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                components.push(component);
            }
        }
    }
    components
}

#[cfg(test)]
#[test]
fn components_are_found_without_recursion() {
    // A chain of 100,000, then a ring of three at its end.
    let mut edges: Vec<Vec<usize>> = (1..=100_000).map(|next| vec![next]).collect();
    edges.push(vec![100_001]);
    edges.push(vec![100_002]);
    edges.push(vec![100_000]);
    let mut rings: Vec<Vec<usize>> = strongly_connected(&edges)
        .into_iter()
        .filter(|component| component.len() > 1)
        .collect();
    assert_eq!(rings.len(), 1);
    rings[0].sort_unstable();
    assert_eq!(rings[0], [100_000, 100_001, 100_002]);
}

#[cfg(test)]
#[test]
fn checker_text_matches_source_at_every_character_boundary() {
    use gcsl2_diagnostics::{TextRange, TextSize};

    let file = FileId::from_index(0);
    let prelude = gcsl2_syntax::parse(file, PRELUDE);
    let mut checker = Checker::start(Modules::new(), (file, &prelude), false);
    for source in [
        "",
        "x = (1: Int)\ny = (x: Float)",
        "type `a λ` = List< Int | None >\r\n# 😀\r\n`clé` = \"déjà\"",
        "a = 1  # value\r\n  - 2\nb = (foo: { count: Int; n: T })",
        "fn missing(, a:, b) { x = )\n y = (\n # incomplete",
        "type Broken::\nlet item = `unfinished\n⊕\nvalue = \"🧩",
    ] {
        checker.source = gcsl2_syntax::parse(file, source).syntax();
        let offsets = (0..=source.len()).filter(|&i| source.is_char_boundary(i));
        for start in offsets.clone() {
            for end in offsets.clone().filter(|&end| end >= start) {
                let range = TextRange::new(
                    TextSize::try_from(start).unwrap(),
                    TextSize::try_from(end).unwrap(),
                );
                assert_eq!(
                    checker.text(range),
                    &source[start..end],
                    "{source:?} {range:?}"
                );
            }
        }
    }
}

/// What a global of an answer's part reads, which a program that links
/// the part gives it.
#[derive(Clone, Debug)]
pub(crate) enum Link {
    /// A top-level definition, which the computation took from its answer.
    Definition(Definition),
    /// A top-level binding of a unit, at its last value, which the
    /// computation took from the answer for the unit's statements: by
    /// name, and, for one private to a file, the file.
    Field {
        unit: UnitId,
        name: Arc<str>,
        private: Option<FileId>,
    },
}

/// The answers a request found for a program: each top-level
/// definition's, and each unit's statements'.
#[derive(Default)]
pub struct ProgramAnswers {
    /// Each top-level definition's answer, of those that have one.
    pub definitions: HashMap<Definition, Arc<CheckedDefinition>>,
    /// Each unit's statements' answer, of those that have one.
    pub units: HashMap<UnitId, UnitAnswer>,
    /// The answer for each statement, checked alone, of the units whose
    /// statements are answered one at a time.
    pub statements: HashMap<(UnitId, usize), Arc<CheckedUnit>>,
}

impl Answers for ProgramAnswers {
    fn answer(&self, definition: Definition) -> Result<Option<Arc<CheckedDefinition>>, Stopped> {
        Ok(self.definitions.get(&definition).cloned())
    }

    fn unit(&self, unit: UnitId) -> Result<UnitAnswer, Stopped> {
        Ok(self.units.get(&unit).cloned().unwrap_or(UnitAnswer::None))
    }

    fn statement(&self, unit: UnitId, index: usize) -> Result<Option<Arc<CheckedUnit>>, Stopped> {
        Ok(self.statements.get(&(unit, index)).cloned())
    }

    fn units_first(&self) -> bool {
        !self.units.is_empty()
    }
}

impl Answers for HashMap<Definition, Arc<CheckedDefinition>> {
    fn answer(&self, definition: Definition) -> Result<Option<Arc<CheckedDefinition>>, Stopped> {
        Ok(self.get(&definition).cloned())
    }
}

/// Why [`Answers::answer`] gave nothing: the computation that asked must
/// give up, and gives no answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("checking was stopped")
    }
}

impl std::error::Error for Stopped {}

/// What [`Checker::nest`] reports, once.
const TOO_DEEP: &str = "this expression is nested too deeply to check";

/// A top-level definition of a program: see [`Declared::definitions`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Definition(usize);

/// A top-level definition, checked alone: see
/// [`Declared::check_definition`].
///
/// It carries what a computation that checks the program needs to take it
/// rather than check it again: see [`Answers`] and `Checker::take_answer`.
pub struct CheckedDefinition {
    /// Its type, unless it is wrong in a way that leaves it unknown.
    pub ty: Option<Ty>,
    /// The problems found in it, in the order they were found.
    pub diagnostics: Vec<Diagnostic>,
    /// Its type, if it is checked without fault, or what is known of it.
    result: Result<Arc<ty::FnTy>, Option<Arc<ty::FnTy>>>,
    /// If it is checked without fault, its body, in a fragment built apart.
    /// `None` if its computation could not build it apart.
    body: Option<Body>,
    /// Each use of an `extern` declaration written in it, in the order of
    /// where they are, each once. See [`ExternUse`].
    pub externs: Vec<ExternUse>,
    /// The bindings from outside it that its body read, as
    /// `verify_reads` checks them where it is declared.
    reads: Vec<function::OuterRead>,
    /// The resolved defkind and optional enum member of a definition a
    /// host can list, retained when the definition is checked apart.
    kind: Option<Arc<function::KindBody>>,
    /// Which of them a program reports once, by diagnostic index.
    once: Box<[(usize, reports::Once)]>,
    /// Whether callers can leave replay of this answer to the program.
    /// Library code, recursive groups and links that require checking
    /// another unit's statements need the surrounding checker's state.
    defer: bool,
    /// Whether its type names a lambda checked at each call, whose
    /// instances only its computation can check: step 11 of
    /// `docs/design/checker-on-the-engine.md`.
    lambda: bool,
    /// What its computation learned in it, if it recorded what it learned:
    /// see [`facts`].
    facts: Option<Arc<facts::Facts>>,
    /// Defaults for each parameter of this property, in declaration order.
    defaults: Option<properties::Defaults>,
    /// Data produced once, shared by all answers of a recursive group.
    computation: Arc<DefinitionCheck>,
}

/// The tables, dependencies and binding changes belong to the computation
/// that checked these definitions together. Each member keeps its own
/// signature, body slot, reads, diagnostics and extern uses.
struct DefinitionCheck {
    /// Whether this answer could supply a separately linked fragment.
    builds_apart: bool,
    /// Whether its code needs error message dispatch.
    needs_message: bool,
    /// What each of its part's globals reads, by the global's number
    /// there: the definitions it took from their answers, and the fields of
    /// units whose statements it took from theirs.
    links: Vec<Link>,
    /// Metadata for linking the shared fragment, only if it uses tables.
    tables: Option<Box<Tables>>,
    /// Each file its computation's code mentions, by the file the code is
    /// in, with where it first does: see [`steps`].
    mentions: Vec<((FileId, FileId), Span)>,
    /// Each of the program's bindings its computation changed: whether it
    /// is read, assigned, and its value read, which say which bindings are
    /// never used.
    flags: Vec<(BindingId, bool, bool, bool)>,
    /// Where the bindings its computation found not to report unused are
    /// declared.
    excused: Vec<Span>,
    /// Top-level definitions in completion order. A group keeps every
    /// member here. Replay installs the current member before descending.
    checked: Vec<function::Dependency>,
    /// The meanings of the types its computation declared, which its type
    /// can name, kept while it lasts, and while the other answers of its
    /// group last.
    _meanings: ty::Meanings,
}

impl std::fmt::Debug for CheckedDefinition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedDefinition")
            .field("ty", &self.ty)
            .field("diagnostics", &self.diagnostics)
            .finish_non_exhaustive()
    }
}

impl CheckedDefinition {
    /// A file check takes the same answers as a run. A module check
    /// doesn't need separate bodies. Neither can take a lambda whose
    /// instances have to be checked in the same computation.
    fn takeable(&self, file: bool, unlinked: bool) -> bool {
        !self.lambda
            && (!file
                || self.result.is_err()
                || self.body.is_some()
                || (unlinked && self.computation.builds_apart))
    }

    /// What its computation learned in it, if it recorded what it learned:
    /// see [`facts`].
    pub fn facts(&self) -> Option<&Arc<facts::Facts>> {
        self.facts.as_ref()
    }
}

/// What is at each place of a part's own tables, which a program that
/// links the part puts in its own: see [`Checker::retabled`].
struct Tables {
    /// The type declaration at each place of its part's own table, which
    /// a program that links the part puts in its own: see
    /// [`gcsl2_runtime::ir::Fragment::retabled`].
    types: Vec<Arc<ty::TypeDef>>,
    /// The recursive alias or projected union at each place of the part's
    /// conversion table, which a program that links the part puts in its own.
    coercions: Vec<Ty>,
    /// Where the `extern fn` of the operation at each place of its part's
    /// own table is written, by which a program that links the part finds
    /// it in its own: see [`operation`].
    operations: Vec<Span>,
}

/// A top-level definition's body, checked alone, built apart from any
/// program: a fragment whose root holds a function of it, which captures
/// nothing, in `slot`.
///
/// It is finished when the definition is checked. Finishing it only when a
/// program first links it, which checking a module never does, was tried:
/// an answer then keeps its builder, which holds far more than the
/// fragment, and a run of 3,000 directories took 40 MB more and was
/// slower, for 2% less time checking the module on one thread.
struct Body {
    slot: Slot,
    /// Its fragment, which the other definitions of its group share.
    part: Arc<gcsl2_runtime::ir::Part>,
}

impl Checker<'_> {
    /// Only linked fragments need to translate table indices. An editor
    /// answer or a fragment without tables keeps no translation data.
    fn take_tables(&mut self, part: Option<&gcsl2_runtime::ir::Part>) -> Option<Box<Tables>> {
        let part = part.filter(|part| part.uses_tables())?;
        let types = std::mem::take(&mut self.rt_decls);
        let coercions = std::mem::take(&mut self.conversion_types);
        let operations = self.take_operation_places();
        debug_assert_eq!(part.table_sizes(), (types.len(), coercions.len()));
        debug_assert_eq!(part.operations().len(), operations.len());
        Some(Box::new(Tables {
            types,
            coercions,
            operations,
        }))
    }

    fn unlinked(&self) -> bool {
        self._declared.as_ref().is_some_and(|d| d.unlinked)
    }

    fn standard_host_only(&self) -> bool {
        self._declared
            .as_ref()
            .is_some_and(|declared| declared.standard_host_only)
    }

    /// Checks the program, whose value is that of `file`, a file of unit
    /// `entry`, and lowers it: see [`Declared::check_program`].
    fn check_program(mut self, entry: UnitId, file: FileId) -> Checked {
        self.check_unit(entry);
        let has_listed = self.check_listed_units(entry);
        let typed = self.entry_value.take().unwrap_or(Typed::ERROR);
        self.check_standard_replacements();
        let reads_documents = !self.unlinked() && self.prepare_data_constructors();
        if self._declared.as_ref().is_some_and(|d| d.command_debug)
            && typed.node.is_some()
            && self.diagnostics.error_count() == 0
        {
            let open = self.enter_fragment(entry);
            self.command_debug_body(Span::new(file, self.root(file).text_range()));
            self.builder.reopen_only(open);
        }
        self.resolve_fields();
        self.finish_units();
        // The main lines of the files whose effects run, before the value,
        // in the fragment of the file run's unit.
        let lines = self.main_lines(Some(file));
        let typed = if lines.is_empty() {
            typed
        } else {
            let open = self.enter_fragment(entry);
            let span = Span::new(file, self.root(file).text_range());
            let mut typed = typed;
            let mut before = Vec::new();
            for (owner, line) in lines {
                if owner == file {
                    typed = self.guarded_scope(typed, &line.slots, &line.deferred, span);
                } else if line.deferred.is_empty() {
                    before.extend(line.slots);
                } else {
                    // An imported file finishes before its importer starts.
                    let at = Span::new(owner, self.root(owner).text_range());
                    let unit = self.empty_object(at);
                    let work = self.guarded_scope(unit, &line.slots, &line.deferred, at);
                    if let Some(node) = work.node {
                        let slot = self.slot(node);
                        self.builder.set_step(slot.body, slot.slot);
                        before.push(slot);
                    }
                }
            }
            let typed = self.guarded(typed, &before, span);
            self.builder.reopen_only(open);
            typed
        };
        if self.diagnostics.error_count() == 0 && self.needs_message() {
            self.message_body();
        }
        let facts = self.program_facts();
        let externs = self.extern_uses_of(None);
        let link = !self.unlinked();
        let host_declarations = self.host_declarations(link && self.diagnostics.error_count() == 0);
        let mut root_type = gcsl2_runtime::types::RtType::Any;
        let mut operations = Vec::new();
        let has_errors = self.diagnostics.error_count() != 0;
        let program = match typed.node {
            Some(node) if link && !has_errors => {
                let listed = if has_listed && !self.standard_host_only() {
                    self.listed_definitions(entry)
                } else {
                    Box::default()
                };
                // Each definition taken from its answer is a fragment of
                // the program, read through its global, which reads the
                // definitions it took from theirs through the program's
                // globals of them.
                let externals = self.builder.external_globals();
                let mut linked = Vec::with_capacity(externals.len());
                for global in externals {
                    let link = if let Some((_, answer)) = self.linked.get(&global) {
                        let answer = Arc::clone(answer);
                        let body = answer
                            .body
                            .as_ref()
                            .expect("a definition read through a global has a body");
                        let answer = &answer.computation;
                        let links = self.part_links(&answer.links);
                        gcsl2_runtime::ir::Linked {
                            fragment: self.retabled(answer.tables.as_deref(), &body.part),
                            slot: body.slot,
                            links,
                        }
                    } else {
                        let (answer, slot) = self
                            .linked_units
                            .get(&global)
                            .cloned()
                            .expect("a global built apart reads an answer");
                        let part = answer
                            .part
                            .as_ref()
                            .expect("a unit's answer whose slot is read has a part");
                        let links = self.part_links(&answer.links);
                        gcsl2_runtime::ir::Linked {
                            fragment: self.retabled(answer.tables.as_deref(), part),
                            slot,
                            links,
                        }
                    };
                    linked.push(link);
                }
                if let Some(ty) = self.rt_type(&typed.ty, &HashMap::new()) {
                    root_type = ty;
                }
                let inspect = self.modules.inspects();
                let members = inspect.then(|| self.inspected_members());
                let constructors = reads_documents.then(|| self.data_constructors());
                let traits = self.runtime_traits(inspect);
                operations = self.take_operation_places();
                let mut program = self.builder.finish_linked(node, linked);
                if let Some(constructors) = constructors {
                    program.set_data_constructors(constructors);
                }
                program.set_listed_definitions(listed);
                if let Some(members) = members {
                    program.set_inspected_types(members, traits);
                } else if !traits.is_empty() {
                    program.set_generic_traits(traits);
                }
                if self.modules.prelude().is_some()
                    && let Some(debug) = host_declarations
                        .iter()
                        .find(|decl| decl.standard_prelude && decl.name.as_ref() == "prelude:debug")
                    && let Some(index) = operations.iter().position(|span| *span == debug.span)
                {
                    program.set_pure_operation(index);
                }
                Some(program)
            }
            _ => None,
        };
        Checked {
            program,
            ty: typed.ty,
            root_type,
            host_declarations,
            diagnostics: self.diagnostics.finish(),
            externs,
            operations,
            facts,
            #[cfg(test)]
            checked_prelude_methods: self
                .impls
                .iter()
                .filter(|info| info.prelude && info.trait_def.is_none())
                .flat_map(|info| &info.methods)
                .filter(|method| {
                    !matches!(
                        self.defs[method.source.0].state,
                        function::DefState::Unchecked
                    )
                })
                .count(),
        }
    }

    /// What checking the program learned, if this computation recorded
    /// it: what declaring it learned, what each answer it took learned,
    /// and what it learned itself.
    fn program_facts(&mut self) -> Option<facts::ProgramFacts> {
        let answers = self
            .recorder
            .as_mut()
            .map(|recorder| std::mem::take(&mut recorder.taken))?;
        let program = self.finish_facts(facts::Computation::Program)?;
        Some(facts::ProgramFacts {
            declared: self
                ._declared
                .as_ref()
                .and_then(|declared| declared.facts.clone())
                .unwrap_or_default(),
            answers: answers.into_values().collect(),
            program,
            order: self.modules.order().to_vec(),
        })
    }

    /// The fragment of `part`, an answer's, whose own tables are
    /// `tables`, to link into the program: its own, shared, unless its code
    /// refers to tables of its own, which it then refers to the program's
    /// instead of. A part two answers share is renumbered once. Each type declaration and
    /// conversion of its tables is put in the program's, where it is
    /// found by what it is, so that a type is at one place in the
    /// program's table however many fragments use it, as types as values
    /// need; and so is each operation, found by where its `extern fn` is
    /// written, so that identical calls of it are one call.
    fn retabled(
        &mut self,
        tables: Option<&Tables>,
        part: &Arc<gcsl2_runtime::ir::Part>,
    ) -> Arc<gcsl2_runtime::ir::Fragment> {
        let Some(tables) = tables else {
            debug_assert!(!part.uses_tables());
            return Arc::clone(part.fragment());
        };
        let key = Arc::as_ptr(part.fragment());
        if let Some(fragment) = self.retabled.get(&key) {
            return Arc::clone(fragment);
        }
        let types: Vec<u32> = tables.types.iter().map(|def| self.rt_def(def)).collect();
        let coercions: Vec<u32> = tables
            .coercions
            .iter()
            .map(|ty| self.conversion_index(ty))
            .collect();
        let operations: Vec<u32> = tables
            .operations
            .iter()
            .zip(part.operations())
            .map(|(place, operation)| self.linked_operation(*place, operation, &types))
            .collect();
        let fragment = Arc::new(part.fragment().retabled(&types, &coercions, &operations));
        self.retabled.insert(key, Arc::clone(&fragment));
        fragment
    }

    /// The program's global of each of `links`, what a part's globals
    /// read, in order: a definition's, or the global of a unit's field,
    /// found where the program was checked: see
    /// [`Checker::resolve_fields`].
    fn part_links(&mut self, links: &[Link]) -> Box<[gcsl2_runtime::ir::GlobalId]> {
        links
            .iter()
            .map(|link| match link {
                Link::Definition(definition) => self.def_global(function::DefId(definition.0)),
                Link::Field {
                    unit,
                    name,
                    private,
                } => self.field_globals[&(*unit, name.clone(), *private)],
            })
            .collect()
    }

    /// What each of the globals this computation made for answers reads,
    /// in the order they were made: see [`Link`].
    fn answer_links(&self) -> Vec<Link> {
        self.builder
            .external_globals()
            .into_iter()
            .map(|global| match self.linked.get(&global) {
                Some((id, _)) => Link::Definition(Definition(id.0)),
                None => self
                    .linked_fields
                    .get(&global)
                    .cloned()
                    .expect("a global built apart reads an answer"),
            })
            .collect()
    }

    /// Notes the fields of units that `links`, an answer's, read, checking
    /// each unit, as reading the field here would: the program gives each
    /// a global once every unit is checked ([`resolve_fields`]).
    ///
    /// [`resolve_fields`]: Self::resolve_fields
    fn note_field_links(&mut self, links: &[Link]) {
        for link in links {
            if let Link::Field {
                unit,
                name,
                private,
            } = link
            {
                self.check_unit(*unit);
                self.pending_fields.push((*unit, name.clone(), *private));
            }
        }
    }

    /// Gives each field the answers this computation took read a global of
    /// its last value: once every unit is checked, before their scopes are
    /// let go.
    fn resolve_fields(&mut self) {
        for (unit, name, private) in std::mem::take(&mut self.pending_fields) {
            let key = (unit, name.clone(), private);
            if self.field_globals.contains_key(&key) {
                continue;
            }
            let scope = self.unit_scope(unit);
            let binding = match private {
                Some(file) => scope.private.get(&file).and_then(|names| names.get(&name)),
                None => scope.names.get(&name),
            };
            let Some(slot) =
                binding.and_then(|binding| self.scopes.bindings[binding.0].current.slot)
            else {
                // Wrong, and reported: no program is linked.
                continue;
            };
            let global = self.builder.global(slot.body, slot.slot);
            self.field_globals.insert(key, global);
        }
    }

    /// Checks `units`, as [`Declared::check_units`] does.
    fn check_units(mut self, units: &[UnitId]) -> (Vec<Diagnostic>, Option<facts::ProgramFacts>) {
        self.check_unit_set(units);
        let facts = self.program_facts();
        (self.diagnostics.finish(), facts)
    }

    fn check_unit_set(&mut self, units: &[UnitId]) {
        for unit in units {
            self.check_unit(*unit);
        }
        self.check_static_values();
        self.check_standard_replacements();
        self.finish_units();
        self.main_lines(None);
    }
}

impl Checker<'_> {
    /// A checker of `modules`, with the prelude and every unit declared,
    /// which starts in the prelude's file and ends there: what it declares
    /// depends on the program alone.
    fn start(modules: Modules, (prelude_file, prelude): (FileId, &Parse), record: bool) -> Self {
        let file = prelude_file;
        let modules = std::sync::Arc::new(modules);
        let mut files = HashMap::new();
        let mut sources = std::collections::HashMap::new();
        let mut syntax_errors: std::collections::HashMap<FileId, Vec<_>> =
            std::collections::HashMap::new();
        let mut too_deep = false;
        for (_, unit) in modules.units() {
            for unit_file in &unit.files {
                files.insert(unit_file.file, unit_file.parse.clone());
                sources.insert(unit_file.file, unit_file.parse.syntax());
                for diagnostic in unit_file.parse.diagnostics() {
                    if diagnostic.is_error() {
                        let span = diagnostic.primary.span;
                        syntax_errors.entry(span.file).or_default().push(span.range);
                    }
                }
                too_deep |= unit_file.parse.nested_too_deeply();
            }
        }
        for errors in syntax_errors.values_mut() {
            errors.sort_by_key(|range| (range.start(), range.end()));
        }
        sources.insert(prelude_file, prelude.syntax());
        let mut file_imports: std::collections::HashMap<FileId, std::collections::HashSet<UnitId>> =
            std::collections::HashMap::new();
        for (path, target) in modules.targets() {
            file_imports.entry(path.file).or_default().insert(target);
        }
        // A host's prelude is as good as imported by each file that sees it.
        let mut file_preludes = std::collections::HashMap::new();
        for (_, unit) in modules.units() {
            for unit_file in &unit.files {
                if let Some(prelude) = unit_file.prelude {
                    file_preludes.insert(unit_file.file, prelude);
                    file_imports
                        .entry(unit_file.file)
                        .or_default()
                        .insert(prelude);
                }
            }
        }
        files.insert(prelude_file, prelude.clone());
        let source = sources[&file].clone();
        let mut checker = Checker {
            _declared: None,
            file,
            source,
            syntax_errors: layered::Fixed::new(syntax_errors),
            modules: modules.clone(),
            units: layered::Table::default(),
            unit_stack: Vec::new(),
            files: Arc::new(files),
            sources: std::cell::RefCell::new(sources),
            entry_value: None,
            entry_file: None,
            imported: layered::LayeredOrdered::default(),
            unit_imports: layered::Fixed::default(),
            type_units: layered::Fixed::default(),
            file_imports: layered::Fixed::new(file_imports),
            sealed: layered::Fixed::default(),
            file_preludes: layered::Fixed::new(file_preludes),
            builder: ProgramBuilder::new(),
            diagnostics: reports::Reports::default(),
            scopes: Scopes::default(),
            declaring: None,
            flow: flow::Flow::default(),
            next_seq: 0,
            reads: layered::Layered::default(),
            defs: layered::Table::default(),
            def_at: layered::Layered::default(),
            trials: control::Trials::default(),
            on_demand: Vec::new(),
            callables: Vec::new(),
            excused: std::collections::HashSet::new(),
            probe: None,
            call_only_ok: None,
            wrapped_thunk: None,
            kinded_body: None,
            body_proper: None,
            constants: HashMap::new(),
            constant_horizon: None,
            property_defaults: HashMap::new(),
            generics: std::collections::HashMap::new(),
            generic_log: Vec::new(),
            instances_checking: 0,
            type_defs: ty::Meanings::default(),
            declared_at: layered::Layered::default(),
            implicit_members: layered::Layered::default(),
            conversion_types: Vec::new(),
            operations: Vec::new(),
            extern_uses: Vec::new(),
            prechecked: Vec::new(),
            explaining: None,
            generic_ok: None,
            bindable_ok: None,
            implicit_scope: None,
            reported_clashes: Vec::new(),
            rt_defs: layered::Layered::default(),
            rt_decls: Vec::new(),
            coercing: Vec::new(),
            branch_sources: Default::default(),
            depth: 0,
            // Input the parser found nested too deeply was reported once, by
            // it.
            too_deep,
            traits: layered::Layered::default(),
            trait_order: Vec::new(),
            impls: layered::Fixed::default(),
            methods: layered::Fixed::default(),
            statics: layered::Fixed::default(),
            static_values: HashMap::new(),
            method_index: layered::Fixed::default(),
            enum_traits: layered::Fixed::default(),
            traits_ready: false,
            members_to_check: Vec::new(),
            prelude: layered::Fixed::default(),
            in_prelude: false,
            prelude_root: gcsl2_runtime::ir::BodyId::ROOT,
            file_scope: 0,
            root_depth: 0,
            dispatches: std::collections::HashMap::new(),
            overloads: std::collections::HashMap::new(),
            throughs: std::collections::HashMap::new(),
            object_calls: std::collections::HashMap::new(),
            ordered_methods: std::collections::HashMap::new(),
            through_given: None,
            open_type_ok: None,
            open_types: std::collections::HashMap::new(),
            prelude_span: Span::new(file, gcsl2_diagnostics::TextRange::default()),
            method_callee: None,
            pending_bounds: Vec::new(),
            pending_escaping: Vec::new(),
            throwing: vec![failure::Errors::none()],
            trying: false,
            last_given: None,
            def_calls: Vec::new(),
            def_call_set: std::collections::HashMap::new(),
            calls_of: std::collections::HashMap::new(),
            next_call: 0,
            changed_defs: Vec::new(),
            guard_facts: None,
            statement_guards: StatementGuards::default(),
            callee_binding: None,
            operation_used: None,
            callee_operation: None,
            callee_shown: None,
            steps: Vec::new(),
            last_step: None,
            mentions: HashMap::new(),
            file_lines: HashMap::new(),
            body_kinds: Vec::new(),
            body_fails: Vec::new(),
            units_begun_at: Vec::new(),
            answering: false,
            unanswerable: false,
            found_statements: Vec::new(),
            found_defs: Vec::new(),
            answers: None,
            linked: HashMap::new(),
            stopped: false,
            declared_defs: 0,
            checked_top_level: Vec::new(),
            unit_captures: Vec::new(),
            answering_unit: None,
            reached: Vec::new(),
            split_units: HashSet::new(),
            checking: Vec::new(),
            deferred: Vec::new(),
            split_taken: HashSet::new(),
            group: Vec::new(),
            retabled: HashMap::new(),
            linked_units: HashMap::new(),
            linked_fields: HashMap::new(),
            taken_units: HashSet::new(),
            taken_bindings: HashSet::new(),
            pending_fields: Vec::new(),
            field_globals: HashMap::new(),
            recorder: record.then(Box::default),
        };
        checker.scopes.file = Some(file);
        checker.root_depth = checker.builder.depth();
        // The built-in types are in a scope around the prelude's, which is
        // around each unit's chain.
        checker.scopes.push();
        checker.declare_prelude(prelude_file);
        checker.load_prelude(prelude_file, prelude);
        checker.declare_units();
        checker.switch_file(prelude_file);
        checker
    }

    /// What this checker, which has declared a program and checked none of
    /// its code, declared: to share with the computations that check it.
    fn into_declared(mut self) -> Declared {
        debug_assert!(
            self.unit_stack.is_empty()
                && self.entry_value.is_none()
                && self.flow.is_empty()
                && self.callables.is_empty()
                && self.on_demand.is_empty()
                && self.generics.is_empty()
                && self.generic_log.is_empty()
                && self.members_to_check.is_empty()
                && self.pending_bounds.is_empty()
                && self.pending_escaping.is_empty()
                && self.def_calls.is_empty()
                && self.changed_defs.is_empty()
                && self.dispatches.is_empty()
                && self.ordered_methods.is_empty()
                && self.overloads.is_empty()
                && self.throughs.is_empty()
                && self.open_types.is_empty()
                && self.conversion_types.is_empty()
                && self.excused.is_empty()
                && self.reported_clashes.is_empty()
                && self.throwing.len() == 1
                && self.traits_ready
                && self.declaring.is_none()
                && !self.trials.active()
                && self.depth == 0
                && self.scopes.file == Some(self.file),
            "declaring a program checks none of its code"
        );
        Declared {
            reused: None,
            standard_host_only: false,
            command_debug: false,
            unlinked: false,
            graph: None,
            file: self.file,
            files: self.files,
            syntax_errors: self.syntax_errors,
            modules: self.modules,
            units: self.units.into_shared(),
            split: module::SplitIndex::default(),
            completion_methods: function::CompletionMethods::default(),
            imported: self.imported.into_shared(),
            unit_imports: self.unit_imports,
            type_units: self.type_units,
            file_imports: self.file_imports,
            sealed: self.sealed,
            file_preludes: self.file_preludes,
            builder: self.builder,
            diagnostics: self.diagnostics.finish(),
            scopes: self.scopes.scopes,
            bindings: self.scopes.bindings.into_shared(),
            next_seq: self.next_seq,
            reads: self.reads.into_shared(),
            defs: self.defs.into_shared(),
            def_at: self.def_at.into_shared(),
            _meanings: self.type_defs,
            declared_at: self.declared_at.into_shared(),
            implicit_members: self.implicit_members.into_shared(),
            rt_defs: self.rt_defs.into_shared(),
            too_deep: self.too_deep,
            traits: self.traits.into_shared(),
            trait_order: self.trait_order,
            impls: self.impls,
            methods: self.methods,
            method_index: self.method_index,
            statics: self.statics,
            enum_traits: self.enum_traits,
            prelude: self.prelude,
            file_scope: self.file_scope,
            root_depth: self.root_depth,
            prelude_span: self.prelude_span,
            body_kinds: self.body_kinds,
            body_fails: self.body_fails,
            extern_uses: Arc::new(
                self.extern_uses
                    .into_iter()
                    .map(|(_, found)| found)
                    .collect(),
            ),
            facts: None,
        }
    }

    /// A checker of the program `declared` declares, from where declaring
    /// it left off, with state of its own: what it changes of what is
    /// declared, it changes only for itself. `entry`, the file run, if
    /// there is one, is the one file whose own value is made.
    ///
    /// One `answering` for one top-level definition builds it in a program
    /// of its own, from nothing: its body, in a fragment whose root is its
    /// parent, and what it uses that the program declares, the prelude's
    /// methods and other top-level definitions, in the same fragment. So
    /// it shares no builder, and no table by body, with what is declared.
    fn over(declared: &Arc<Declared>, entry: Option<FileId>, answering: bool) -> Self {
        let mut scopes = Scopes {
            scopes: declared.scopes.clone(),
            bindings: layered::Table::over(declared.bindings.clone()),
            file: None,
        };
        scopes.file = Some(declared.file);
        let source = declared.files[&declared.file].syntax();
        Checker {
            _declared: Some(declared.clone()),
            file: declared.file,
            source: source.clone(),
            syntax_errors: declared.syntax_errors.share(),
            modules: declared.modules.clone(),
            units: layered::Table::over(declared.units.clone()),
            unit_stack: Vec::new(),
            files: declared.files.clone(),
            sources: std::cell::RefCell::new(HashMap::from([(declared.file, source)])),
            entry_value: None,
            entry_file: entry,
            imported: layered::LayeredOrdered::over(declared.imported.clone()),
            unit_imports: declared.unit_imports.share(),
            type_units: declared.type_units.share(),
            file_imports: declared.file_imports.share(),
            sealed: declared.sealed.share(),
            file_preludes: declared.file_preludes.share(),
            builder: if answering {
                ProgramBuilder::new()
            } else {
                declared.builder.clone()
            },
            // Only the whole program publishes declaration diagnostics.
            // Independent answers start with an empty, private log.
            diagnostics: {
                let mut reports = reports::Reports::default();
                if !answering {
                    for diagnostic in &declared.diagnostics {
                        reports.push(diagnostic.clone(), None);
                    }
                }
                reports
            },
            scopes,
            declaring: None,
            flow: flow::Flow::default(),
            next_seq: declared.next_seq,
            reads: layered::Layered::over(declared.reads.clone()),
            defs: layered::Table::over(declared.defs.clone()),
            def_at: layered::Layered::over(declared.def_at.clone()),
            trials: control::Trials::default(),
            on_demand: Vec::new(),
            callables: Vec::new(),
            excused: HashSet::new(),
            probe: None,
            call_only_ok: None,
            wrapped_thunk: None,
            kinded_body: None,
            body_proper: None,
            constants: HashMap::new(),
            constant_horizon: None,
            property_defaults: HashMap::new(),
            generics: HashMap::new(),
            generic_log: Vec::new(),
            instances_checking: 0,
            type_defs: ty::Meanings::default(),
            declared_at: layered::Layered::over(declared.declared_at.clone()),
            implicit_members: layered::Layered::over(declared.implicit_members.clone()),
            conversion_types: Vec::new(),
            operations: Vec::new(),
            // What declaring found is the program's, not a definition's.
            extern_uses: declared
                .extern_uses
                .iter()
                .map(|found| (None, found.clone()))
                .collect(),
            prechecked: Vec::new(),
            explaining: None,
            generic_ok: None,
            bindable_ok: None,
            implicit_scope: None,
            reported_clashes: Vec::new(),
            // Its own builder's table of types starts empty.
            rt_defs: if answering {
                layered::Layered::default()
            } else {
                layered::Layered::over(declared.rt_defs.clone())
            },
            rt_decls: Vec::new(),
            coercing: Vec::new(),
            branch_sources: Default::default(),
            depth: 0,
            too_deep: declared.too_deep,
            traits: layered::Layered::over(declared.traits.clone()),
            trait_order: declared.trait_order.clone(),
            impls: declared.impls.share(),
            methods: declared.methods.share(),
            statics: declared.statics.share(),
            static_values: HashMap::new(),
            method_index: declared.method_index.share(),
            enum_traits: declared.enum_traits.share(),
            traits_ready: true,
            members_to_check: Vec::new(),
            prelude: declared.prelude.share(),
            in_prelude: false,
            prelude_root: gcsl2_runtime::ir::BodyId::ROOT,
            file_scope: declared.file_scope,
            root_depth: declared.root_depth,
            dispatches: HashMap::new(),
            overloads: HashMap::new(),
            throughs: HashMap::new(),
            object_calls: HashMap::new(),
            ordered_methods: HashMap::new(),
            through_given: None,
            open_type_ok: None,
            open_types: HashMap::new(),
            prelude_span: declared.prelude_span,
            method_callee: None,
            pending_bounds: Vec::new(),
            pending_escaping: Vec::new(),
            throwing: vec![failure::Errors::none()],
            trying: false,
            last_given: None,
            def_calls: Vec::new(),
            def_call_set: HashMap::new(),
            calls_of: HashMap::new(),
            next_call: 0,
            changed_defs: Vec::new(),
            guard_facts: None,
            statement_guards: StatementGuards::default(),
            callee_binding: None,
            operation_used: None,
            callee_operation: None,
            callee_shown: None,
            steps: Vec::new(),
            last_step: None,
            mentions: HashMap::new(),
            file_lines: HashMap::new(),
            body_kinds: if answering {
                Vec::new()
            } else {
                declared.body_kinds.clone()
            },
            body_fails: if answering {
                Vec::new()
            } else {
                declared.body_fails.clone()
            },
            units_begun_at: Vec::new(),
            answering,
            unanswerable: false,
            found_statements: Vec::new(),
            found_defs: Vec::new(),
            answers: None,
            linked: HashMap::new(),
            stopped: false,
            declared_defs: declared.defs.len(),
            checked_top_level: Vec::new(),
            unit_captures: Vec::new(),
            answering_unit: None,
            reached: Vec::new(),
            split_units: HashSet::new(),
            checking: Vec::new(),
            deferred: Vec::new(),
            split_taken: HashSet::new(),
            group: Vec::new(),
            retabled: HashMap::new(),
            linked_units: HashMap::new(),
            linked_fields: HashMap::new(),
            taken_units: HashSet::new(),
            taken_bindings: HashSet::new(),
            pending_fields: Vec::new(),
            field_globals: HashMap::new(),
            recorder: declared.facts.is_some().then(Box::default),
        }
    }

    /// The root of `file`'s tree, as this checker finds the nodes in it:
    /// made the first time it is needed.
    pub(crate) fn root(&self, file: FileId) -> SyntaxNode {
        self.try_root(file).expect("every file checked is known")
    }

    /// The root of `file`'s tree, as [`root`](Self::root) gives it, if
    /// `file` is one of the program's.
    pub(crate) fn try_root(&self, file: FileId) -> Option<SyntaxNode> {
        let mut sources = self.sources.borrow_mut();
        if let Some(root) = sources.get(&file) {
            return Some(root.clone());
        }
        let root = self.files.get(&file)?.syntax();
        sources.insert(file, root.clone());
        Some(root)
    }
}

// What a program declares can be sent and shared between threads, so that
// the computations that check it can start from it on any thread: it holds
// places rather than syntax nodes. See `docs/design/checker-on-the-engine.md`,
// "What step 8 must change".
const _: fn() = {
    fn shared<T: Send + Sync>() {}
    fn declared() {
        shared::<function::Def>();
        shared::<traits::TraitInfo>();
        shared::<traits::ImplInfo>();
        shared::<traits::Candidate>();
        shared::<traits::MethodIndex>();
        shared::<traits::Prelude>();
        shared::<module::UnitState>();
        shared::<module::Imported>();
        shared::<block::Scope>();
        shared::<block::BindingInfo>();
        shared::<named::Declared>();
        shared::<PendingBound>();
        shared::<Modules>();
        shared::<Declared>();
    }
    declared
};

/// A checked expression: its type and, unless it is wrong, its node.
#[derive(Clone, Debug)]
pub(crate) struct Typed {
    node: Option<NodeId>,
    ty: Ty,
}

impl Typed {
    const ERROR: Typed = Typed {
        node: None,
        ty: Ty::Error,
    };

    fn new(node: NodeId, ty: Ty) -> Self {
        Self {
            node: Some(node),
            ty,
        }
    }
}

/// Required statements in a block or choice of branches. A loop can
/// already have the statements in its plan while the result is still lazy.
#[derive(Clone, Copy, Default)]
struct StatementGuards {
    statements: bool,
    result: bool,
}

impl StatementGuards {
    fn any(self) -> bool {
        self.statements || self.result
    }

    fn merge(&mut self, other: Self) {
        self.statements |= other.statements;
        self.result |= other.result;
    }
}

/// A slot, with the body it belongs to and that body's depth, counting a
/// fragment's root body as one. A slot of another fragment's root is read
/// through a global: see [`Checker::load`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SlotAt {
    depth: usize,
    slot: Slot,
    body: gcsl2_runtime::ir::BodyId,
}

impl SlotAt {
    /// `slot` of the body open at `depth` in `builder`.
    fn at(builder: &ProgramBuilder, depth: usize, slot: Slot) -> Self {
        Self {
            depth,
            slot,
            body: builder.open_bodies()[depth - 1],
        }
    }
}

/// Where a statement is written, or a definition or `impl` inside one:
/// the file, and where in its tree. What is declared holds places rather
/// than syntax nodes, which cannot be sent between threads, and a
/// computation finds each again in a root of the file's tree of its own:
/// see [`Checker::statement`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Place {
    file: FileId,
    ptr: gcsl2_syntax::SyntaxNodePtr,
}

impl Place {
    /// Where `node`, in `file`, is.
    pub(crate) fn new(file: FileId, node: &SyntaxNode) -> Self {
        Self {
            file,
            ptr: gcsl2_syntax::SyntaxNodePtr::new(node),
        }
    }

    /// Where it is in its file.
    pub(crate) fn span(&self) -> Span {
        Span::new(self.file, self.ptr.text_range())
    }
}

impl Checker<'_> {
    /// The statement at `place`, found again in its file's tree.
    ///
    /// # Panics
    ///
    /// If `place` is not where a statement, a definition or an `impl` is.
    pub(crate) fn statement(&self, place: &Place) -> gcsl2_syntax::ast::Stmt {
        gcsl2_syntax::ast::Stmt::cast(place.ptr.to_node(&self.root(place.file)))
            .expect("a place of a statement is where one is")
    }

    /// The definition at `place`.
    ///
    /// # Panics
    ///
    /// If no definition is there.
    pub(crate) fn fn_def(&self, place: &Place) -> gcsl2_syntax::ast::FnDef {
        match self.statement(place) {
            gcsl2_syntax::ast::Stmt::FnDef(def) => def,
            gcsl2_syntax::ast::Stmt::KindDef(def) => def.definition(),
            gcsl2_syntax::ast::Stmt::KindedDef(def) => def.definition(),
            gcsl2_syntax::ast::Stmt::Property(decl) => decl.definition(),
            _ => panic!("a place of a definition is where one is"),
        }
    }

    /// The `impl` at `place`.
    ///
    /// # Panics
    ///
    /// If no `impl` is there.
    pub(crate) fn impl_decl(&self, place: &Place) -> gcsl2_syntax::ast::ImplDecl {
        match self.statement(place) {
            gcsl2_syntax::ast::Stmt::Impl(decl) => decl,
            _ => panic!("a place of an `impl` is where one is"),
        }
    }
}

/// A computation that checks code: what the program declares, which it
/// changes only for itself, and the state of the code it is checking. See
/// [`Declared`].
pub(crate) struct Checker<'a> {
    /// The program's declarations it started from, if it did not make them
    /// itself: kept while it lasts, since what their types mean is
    /// forgotten when they are dropped.
    _declared: Option<Arc<Declared>>,
    file: FileId,
    /// The file's syntax tree, for reading the source around a node.
    source: SyntaxNode,
    /// Where the syntax errors are, by file, each file's in order of where
    /// they start.
    syntax_errors: layered::Fixed<HashMap<FileId, Vec<gcsl2_diagnostics::TextRange>>>,
    /// The program's units. See [`module`].
    modules: std::sync::Arc<Modules>,
    /// What is known about each unit, by its identifier.
    units: layered::Table<module::UnitState>,
    /// The units whose scopes are on the stack, from
    /// [`module::CHAIN_START`]: the chain of the unit being checked.
    unit_stack: Vec<UnitId>,
    /// Each file's syntax tree, by its identifier, as parsed.
    files: Arc<HashMap<FileId, Parse>>,
    /// The root of each file's tree this checker has made, by the file's
    /// identifier: see [`Checker::root`].
    sources: std::cell::RefCell<HashMap<FileId, SyntaxNode>>,
    /// The result of the file run, once its unit has been checked.
    entry_value: Option<Typed>,
    /// The file run, whose value is the program's, if there is one.
    entry_file: Option<FileId>,
    /// What each binding an import made refers to, in the order of the
    /// bindings, so that those made on trial can be forgotten at once.
    imported: layered::LayeredOrdered<block::BindingId, module::Imported>,
    /// The bindings each import at a unit's top level made, by where the
    /// import is, which are made before the unit is checked.
    unit_imports: layered::Fixed<HashMap<Span, Vec<block::BindingId>>>,
    /// The unit each type declared at a unit's top level is declared in,
    /// by its declaration's identity.
    type_units: layered::Fixed<HashMap<ty::DeclId, UnitId>>,
    /// The units each file imports, anywhere in it: their extensions'
    /// `impl`s, and their enums' members, are in scope there.
    file_imports: layered::Fixed<HashMap<FileId, HashSet<UnitId>>>,
    /// The sealed types, by their declarations' identities, with the unit
    /// that can make their values.
    sealed: layered::Fixed<HashMap<ty::DeclId, Option<UnitId>>>,
    /// The unit of each file's host prelude, if its host gives it one.
    file_preludes: layered::Fixed<HashMap<FileId, UnitId>>,
    builder: ProgramBuilder,
    diagnostics: reports::Reports,
    scopes: Scopes,
    /// The name of the binding whose value is being checked, which is not
    /// defined yet.
    declaring: Option<std::sync::Arc<str>>,
    /// The current body's flow state, suspended together across units.
    flow: flow::Flow,
    /// Version numbers remain unique even across a suspended body.
    next_seq: u64,
    /// What each name checked read, by the name's place in the source.
    reads: layered::Layered<Span, Read>,
    /// Every definition declared so far.
    defs: layered::Table<function::Def>,
    /// The definition declared by each `fn`, by its place in the source.
    def_at: layered::Layered<Span, function::DefId>,
    /// Changes a speculative check must undo. See [`Checker::checkpoint`].
    trials: control::Trials,
    /// The definitions being checked before their declarations, innermost
    /// last.
    on_demand: Vec<function::DefId>,
    /// The callables whose bodies are being checked, innermost last.
    callables: Vec<function::Callable>,
    /// The names of bindings that are not to be reported unused, where
    /// they are declared, because a use of them was reported already.
    excused: std::collections::HashSet<Span>,
    /// What checking a lambda's body on trial has found about its
    /// parameters' types, while one is.
    probe: Option<function::Probe>,
    /// Where a call-only parameter is named where it may be: as what a
    /// call calls, or as what it gives another call-only parameter.
    call_only_ok: Option<gcsl2_diagnostics::TextRange>,
    /// While an argument given to a `Thunk` parameter is wrapped, where it
    /// is and the parameter's name: the body that wraps it is the callable
    /// checked at that place. See [`Checker::wrap`].
    wrapped_thunk: Option<(Span, Option<Arc<str>>)>,
    /// While the body of a definition of a kind is checked, where it is
    /// and the definition: it is checked as a callable of no arguments,
    /// and reported as the definition's. See [`crate::kinds`].
    kinded_body: Option<(Span, function::DefId)>,
    /// The body proper of the definition of a kind last checked, which
    /// holds the properties put on it as its entry does. See
    /// [`crate::properties`].
    body_proper: Option<gcsl2_runtime::ir::BodyId>,
    /// The value of each binding at a unit's top level whose value is a
    /// constant, as a property's argument can be, worked out where it is
    /// declared: kept apart from the bindings, which few are. See
    /// [`crate::properties`].
    constants: HashMap<BindingId, properties::Constant>,
    /// While the value of a binding in a block is worked out as a constant
    /// where it is named, where the binding is declared: a name in its
    /// value means what it means there. See [`crate::properties`].
    constant_horizon: Option<Span>,
    /// For each property checked, the value of each of its parameters'
    /// defaults, a constant, worked out where it is declared; `None` for
    /// one with none. See [`crate::properties`].
    property_defaults: HashMap<function::DefId, properties::Defaults>,
    /// The lambdas checked at each call made so far.
    generics: std::collections::HashMap<generic::LambdaId, generic::Generic>,
    /// Each lambda made and instance begun, with the number of its body,
    /// in order, which is the order of their bodies: see
    /// [`Checker::restore_generics`].
    generic_log: Vec<(usize, generic::LambdaId)>,
    /// How many instances of such lambdas are being checked, one inside
    /// another.
    instances_checking: usize,
    /// Every type declared, whose meanings are forgotten when the checker
    /// is dropped.
    type_defs: ty::Meanings,
    /// Each type declared, and each type parameter, by where it is
    /// written, so that one written once is one type however many times
    /// it is checked, as the body of a loop is: see
    /// [`Checker::type_def_at`].
    declared_at: layered::Layered<ty::DeclId, named::Declared>,
    /// The members of implicit enums, by their identities, which are their
    /// enums' and their names: see [`Checker::implicit_member`].
    implicit_members: layered::Layered<ty::DeclId, std::sync::Arc<ty::TypeDef>>,
    /// The recursive alias or projected union at each position in the
    /// program's conversion table.
    conversion_types: Vec<Ty>,
    /// The operation of each `extern fn` this computation put in the
    /// program's table, by where the `extern fn` is written: see
    /// [`operation`].
    operations: Vec<(Span, gcsl2_runtime::ir::OpId)>,
    /// Each use of an `extern` declaration found, with the top-level
    /// definition being checked when it was, as for diagnostics.
    extern_uses: Vec<(Option<function::DefId>, ExternUse)>,
    /// The arguments of the generic call being checked that were checked
    /// already, to work out its type arguments, by their places in the
    /// source.
    prechecked: Vec<(gcsl2_diagnostics::TextRange, Typed)>,
    /// Parts of a thunk expression currently being checked.
    explaining: Option<Box<explain::Parts>>,
    /// Where a generic definition is named where it may be: as what a call
    /// calls, or given its type arguments.
    generic_ok: Option<gcsl2_diagnostics::TextRange>,
    /// Where a function in an object is named so that it stays one a read
    /// through an object binds: as what a call calls, with no scope, or as
    /// the whole value of a field of the block whose scope is given, which
    /// is a function's own only if it is declared in that block, as `g =
    /// boots` beside `fn boots`. Named anywhere else, it is kept to its own
    /// block's fields. See [`Checker::def_ref`].
    bindable_ok: Option<(gcsl2_diagnostics::TextRange, Option<usize>)>,
    /// The type of the value a `match` or `is` tests, while its types are
    /// worked out: where a member of an implicit enum that is not declared
    /// is found.
    implicit_scope: Option<Ty>,
    /// The members of implicit enums whose clashes have been reported, by
    /// where each was made.
    reported_clashes: Vec<(Option<Span>, Option<Span>)>,
    /// Where each type declaration is in the program's table, by its
    /// identity.
    rt_defs: layered::Layered<ty::DeclId, typevalue::RuntimeDef>,
    /// The type declarations this computation put in its builder's table,
    /// in order: for one answering for a definition, whose builder's table
    /// starts empty, the declaration at each place of it, which a program
    /// that links its fragment puts in its own table.
    rt_decls: Vec<std::sync::Arc<ty::TypeDef>>,
    /// The pairs of types whose conversion is being worked out, for types
    /// that refer to themselves.
    coercing: Vec<(Ty, Ty)>,
    /// Types of individual branches for projections of a joined result.
    branch_sources: convert::BranchSources,
    /// How much of the stack checking is taking, as [`Checker::nest`]
    /// counts it.
    depth: usize,
    /// Whether checking has nested too deeply, which is reported once.
    too_deep: bool,
    /// The traits declared, by their declarations' identities.
    traits: layered::Layered<ty::DeclId, traits::TraitInfo>,
    /// The traits declared, in the order they were first declared, which
    /// is the program's order of declarations, not of checking: see
    /// [`Checker::finish_traits`].
    trait_order: Vec<ty::DeclId>,
    /// Every `impl`: the prelude's, then the file's.
    impls: layered::Fixed<Vec<traits::ImplInfo>>,
    /// The `impl`s that give a method of each name, once every `impl` is
    /// known.
    methods: layered::Fixed<HashMap<std::sync::Arc<str>, Vec<traits::Candidate>>>,
    /// The candidates in `methods` for each name, by what their `impl`s'
    /// types can fit.
    method_index: layered::Fixed<HashMap<std::sync::Arc<str>, traits::MethodIndex>>,
    /// The `impl`s that give a `static fn` of each name, by their places
    /// in `impls`, in order, once every `impl` is known.
    statics: layered::Fixed<HashMap<std::sync::Arc<str>, Vec<usize>>>,
    /// Static initializers already reached in this computation. A `None`
    /// value is being checked, and cannot be used to infer its own type.
    static_values: HashMap<BindingId, Option<traits::StaticComputed>>,
    /// The trait each enum bounded by one is bounded by, by the enum's
    /// identity.
    enum_traits: layered::Fixed<HashMap<ty::DeclId, std::sync::Arc<ty::NamedTy>>>,
    /// Whether every `impl` is known, and so what each trait means.
    traits_ready: bool,
    /// The members of enums declared before that, to check then.
    members_to_check: Vec<(std::sync::Arc<ty::TypeDef>, Span)>,
    /// The prelude's traits, which the language uses.
    prelude: layered::Fixed<traits::Prelude>,
    /// Whether the prelude's declarations are being made.
    in_prelude: bool,
    /// The root of the prelude's fragment, the builder's first, which its
    /// unit's is too.
    prelude_root: gcsl2_runtime::ir::BodyId,
    /// The index of the scope of the file's top level, where `impl`s are
    /// written.
    file_scope: usize,
    /// How many bodies are open in the file's body.
    root_depth: usize,
    /// The bodies of the methods the language provides, once made, by the
    /// root of the fragment each is made in.
    /// The methods found while the program runs whose calls must check
    /// their arguments, by where each is read.
    dispatches: std::collections::HashMap<Span, traits::Dispatch>,
    /// The overload sets read as what a call calls, by where each is read,
    /// until the call chooses among them.
    overloads: std::collections::HashMap<Span, traits::Overload>,
    /// The methods read through a type as what a call calls, by where
    /// each is read, until the call gives the value they are called on.
    throughs: std::collections::HashMap<Span, traits::Through>,
    /// The methods of every object, or of every iterable that make an
    /// object, read as what a call calls, by where each is read, until the
    /// call works out its result's type from the value it is called on.
    object_calls: std::collections::HashMap<Span, traits::ObjectCall>,
    /// Direct calls of bundled methods that have a separate implementation
    /// when their callback is ordered. Consumed as each call is checked.
    ordered_methods: std::collections::HashMap<Span, function::OrderedMethod>,
    /// The type of the value last given to a method read through a type,
    /// before it was given the type named.
    through_given: Option<Ty>,
    /// Where a generic type may be named without its type arguments: the
    /// name before a dot, whose arguments a call through it finds.
    open_type_ok: Option<gcsl2_diagnostics::TextRange>,
    /// The generic types named without their arguments before a dot, by
    /// where each is named: the type with its parameters, and those
    /// parameters, which a call through it finds from its first argument.
    open_types: std::collections::HashMap<Span, (Ty, Vec<Arc<ty::TypeVar>>)>,
    /// Where the prelude declares `Debug`, which its native method is
    /// shown at.
    prelude_span: Span,
    /// Where a method is read as what a call calls.
    method_callee: Option<Span>,
    /// The bounds that hold a trait that types given in type declarations
    /// must fit, checked once every `impl` is known.
    pending_bounds: Vec<PendingBound>,
    /// An `escaping` parameter in a written type can refer to an alias
    /// whose declaration has not yet been checked.
    pending_escaping: Vec<(Ty, Diagnostic)>,
    /// The errors of the code being checked, innermost last: see
    /// [`failure`].
    throwing: Vec<failure::Errors>,
    /// Whether the code being checked is in a `try` or a `catch`, which
    /// `return`, `break` and `continue` cannot leave.
    trying: bool,
    /// What the argument last given to a parameter was, as far as what a
    /// call throws is concerned.
    last_given: Option<failure::GivenArg>,
    /// Which definitions call which, as caller and callee: see
    /// [`Checker::propagate_throws`].
    def_calls: Vec<function::DefCall>,
    /// The same calls, as caller, callee and whether the call is in a
    /// `try`'s body, to find one quickly; for one that is, what the callee
    /// was known to throw when it was found, which the `catch` handles.
    def_call_set: std::collections::HashMap<(function::DefId, function::DefId, bool), Ty>,
    /// The calls each definition makes or is the callee of.
    calls_of: std::collections::HashMap<function::DefId, Vec<function::DefCall>>,
    /// The number the next call found gets, which orders calls.
    next_call: u64,
    /// The definitions whose states have changed since what each throws
    /// was last propagated: see [`Checker::propagate_throws`].
    changed_defs: Vec<function::DefId>,
    /// What the statement just checked tells about types after it, once it
    /// has run: so, if it is a guard.
    guard_facts: Option<Vec<flow::Fact>>,
    /// The guards of the block or branch just checked.
    statement_guards: StatementGuards,
    /// The binding a call's callee names, if it is a name.
    callee_binding: Option<block::BindingId>,
    /// Where an `extern fn` was last used, as a call's callee is checked,
    /// and what provides it.
    operation_used: Option<(Span, operation::Provider)>,
    /// What provides a call's callee, if it is an `extern fn`: a host's
    /// operation, or a primitive of the runtime.
    callee_operation: Option<operation::Provider>,
    /// That callee's name, as it is written at the call, for a refusal of
    /// what it is given.
    callee_shown: Option<String>,
    /// The stretches of code whose steps are being gathered, innermost
    /// last: see [`steps`].
    steps: Vec<steps::StepScope>,
    /// The read of the step made last: see [`Checker::step`].
    last_step: Option<NodeId>,
    /// Each file that code checked here mentions, by the file it is in,
    /// with where it first does: see [`steps`].
    mentions: HashMap<(FileId, FileId), Span>,
    /// The main line of each file whose top level does something ordered:
    /// see [`steps`].
    file_lines: HashMap<FileId, steps::FileLine>,
    /// What each body that is not a function's is, by the body's number.
    body_kinds: Vec<Option<failure::BodyKind>>,
    /// What is known about whether each body's nodes can fail, by the
    /// body's number.
    body_fails: Vec<failure::BodyFails>,
    /// How many definitions were being checked when each unit being
    /// checked, or given its object, was begun, innermost last.
    units_begun_at: Vec<usize>,
    /// Whether this computation answers for one top-level definition,
    /// and so never checks a unit's statements: see
    /// [`Declared::check_definition`].
    answering: bool,
    /// Whether, answering, it met what one definition cannot be checked
    /// alone with yet, so that it gives no answer: a unit's statements, or
    /// definitions that need each other's inferred results.
    unanswerable: bool,
    /// Each unit's statements as declaring the program found them, until
    /// the unit is checked: so that a computation that declares a program
    /// and checks it, as a run does, finds them in its files' trees once.
    /// Another finds them from their places: see
    /// [`Checker::unit_statements`].
    found_statements: Vec<Option<Vec<(FileId, gcsl2_syntax::ast::Stmt)>>>,
    /// The syntax of each definition declared while the program was, by
    /// its identifier, kept the same way: see [`Checker::def_syntax`].
    found_defs: Vec<gcsl2_syntax::ast::FnDef>,
    /// Where it finds answers for the program's top-level definitions,
    /// checked alone, to take rather than check them: see
    /// [`Checker::take_answer`].
    answers: Option<&'a dyn Answers>,
    /// The answers taken, with their definitions, by the globals that read
    /// them, whose fragments the program is linked with.
    linked: HashMap<gcsl2_runtime::ir::GlobalId, (function::DefId, Arc<CheckedDefinition>)>,
    /// Whether its answers stopped giving answers, so that it gives up:
    /// see [`Answers::answer`]. It then checks no other top-level
    /// definition.
    stopped: bool,
    /// How many definitions the program declares, which a computation that
    /// answers for one builds in a fragment of its own.
    declared_defs: usize,
    /// The top-level definitions an answering computation has checked, in
    /// the order they were finished.
    checked_top_level: Vec<function::Dependency>,
    /// Values a definition checked in place read in this unit's scope.
    unit_captures: Vec<module::UnitCapture>,
    /// The unit whose statements an answering computation answers for, if
    /// it does: see [`Declared::check_unit_statements`].
    answering_unit: Option<UnitId>,
    /// The units such a computation read a declared name of without
    /// checking their statements, which checking in place would have, in
    /// the order first read: see [`Checker::reach`].
    reached: Vec<UnitId>,
    /// The units whose statements are answered one at a time, which an
    /// answering computation takes a field of at a time: see
    /// [`Checker::take_split_name`].
    split_units: HashSet<UnitId>,
    /// The units whose statements a computation that checks the program is
    /// checking in place, innermost last: see `Checker::meets_checking`.
    checking: Vec<UnitId>,
    /// Definitions a unit's answer's computation checked, which the
    /// program checks once no unit is being checked: see
    /// `Checker::take_unit`.
    deferred: Vec<function::DefId>,
    /// The statements of such units whose answers it took.
    split_taken: HashSet<(UnitId, usize)>,
    /// The definitions of the group an answering computation answers for,
    /// if it answers for more than one: each is checked here, never taken
    /// from an answer. See [`Declared::check_group`].
    group: Vec<function::DefId>,
    /// The fragment of each part linked into the program, as the program
    /// links it, so that a part shared by a group's answers is one
    /// fragment of the program: see [`Checker::retabled`].
    retabled: HashMap<*const gcsl2_runtime::ir::Fragment, Arc<gcsl2_runtime::ir::Fragment>>,
    /// The part of a unit's answer, and its slot, that each global made
    /// for it reads: see [`Checker::take_unit`].
    linked_units: HashMap<gcsl2_runtime::ir::GlobalId, (Arc<CheckedUnit>, Slot)>,
    /// The field each global made for a unit taken from its answer by an
    /// answering computation reads: see [`Checker::take_answer_here`].
    linked_fields: HashMap<gcsl2_runtime::ir::GlobalId, Link>,
    /// The units an answering computation took from their answers, and the
    /// bindings it made or changed for them.
    taken_units: HashSet<UnitId>,
    taken_bindings: HashSet<BindingId>,
    /// The fields of units that answers the program took read, to give a
    /// global each: see [`Checker::resolve_fields`].
    pending_fields: Vec<(UnitId, Arc<str>, Option<FileId>)>,
    field_globals: HashMap<(UnitId, Arc<str>, Option<FileId>), gcsl2_runtime::ir::GlobalId>,
    /// What it learns, if it records it: see [`facts`].
    recorder: Option<Box<facts::Recorder>>,
}

/// A type given to a type parameter whose bound holds a trait, before the
/// trait's meaning is known: it is checked once every `impl` is.
pub(crate) struct PendingBound {
    /// The type parameter.
    param: std::sync::Arc<str>,
    /// The type it is a parameter of.
    owner: std::sync::Arc<str>,
    /// The type given, and the bound it must fit.
    arg: Ty,
    bound: Ty,
    /// Where the type given is written.
    span: Span,
}

impl Checker<'_> {
    /// Only the bundled prelude guarantees that pulling an ordinary
    /// range means `rangeNext`. A custom prelude can supply a different
    /// helper or declare another iterator implementation in a second file.
    fn bundled_iterator_pull(&self, def: function::DefId, file: FileId) -> bool {
        self.prelude.pull_next == Some(def) && self.bundled_prelude(file)
    }

    /// The private joining helper lives in the bundled iterable library.
    /// Its list operations also depend on the language file and the
    /// other files loaded into its module.
    fn bundled_joined(&self, file: FileId) -> bool {
        self.bundled_library(file, "iterable.gcsl")
    }

    fn bundled_library(&self, file: FileId, name: &str) -> bool {
        let Some(unit) = self.modules.prelude() else {
            return false;
        };
        let files = &self.modules.unit(unit).files;
        files.iter().any(|part| {
            part.file == file
                && PRELUDE_LIBRARY
                    .iter()
                    .any(|source| source.name == name && source.owns(&part.parse))
        }) && files
            .first()
            .is_some_and(|part| self.bundled_prelude(part.file))
    }

    /// The language file and all loaded prelude additions come from
    /// the bundled sources. A host can replace any of them.
    fn bundled_prelude(&self, file: FileId) -> bool {
        self.files
            .get(&file)
            .is_some_and(|parse| PRELUDE_FILE.owns(parse))
            && self.modules.prelude().is_none_or(|unit| {
                self.modules.unit(unit).files.iter().all(|part| {
                    if part.file == file {
                        PRELUDE_FILE.owns(&part.parse)
                    } else {
                        PRELUDE_LIBRARY
                            .iter()
                            .any(|source| source.owns(&part.parse))
                    }
                })
            })
    }

    /// Declares the prelude, which `parse` holds, in a scope of its own,
    /// inside the one that is open: its types, and its `impl`s.
    fn load_prelude(&mut self, file: FileId, parse: &Parse) {
        // Its files: those of the program's prelude unit, if it has one,
        // the language's first, else the one given.
        let files: Vec<(FileId, Parse)> = match self.modules.prelude() {
            Some(unit) => self
                .modules
                .unit(unit)
                .files
                .iter()
                .map(|unit_file| (unit_file.file, unit_file.parse.clone()))
                .collect(),
            None => vec![(file, parse.clone())],
        };
        let mut statements = Vec::new();
        let mut statement_files = Vec::new();
        for (file, parse) in &files {
            for statement in parse.root().statements() {
                statements.push(statement);
                statement_files.push(*file);
            }
        }
        let file = self.switch_file(file);
        self.in_prelude = true;
        self.scopes.push();
        // A unit's scope: what a file of it declares with `let` is its own.
        self.scopes
            .scopes
            .last_mut()
            .expect("the prelude's scope is pushed")
            .unit = true;
        self.file_scope = self.scopes.scopes.len() - 1;
        self.prelude_root = self.builder.current_root();
        let types = self.declare_type_names(&statements, Some(&statement_files));
        self.declare_type_meanings(types);
        let find = |this: &Self, name: &str| match this.scopes.lookup(name) {
            Some((id, _)) => match &this.scopes.bindings[id.0].ty_binding {
                Some(named::TypeBinding::Decl(def)) if def.is_trait() => Some(def.clone()),
                _ => None,
            },
            None => None,
        };
        self.prelude.to_string = find(self, "ToString");
        self.prelude.debug = find(self, "Debug");
        for name in traits::BEHAVIORS {
            if let Some(def) = find(self, name) {
                self.prelude.behaviors.insert(name, def);
            }
        }
        let decl = |this: &Self, name: &str| match this.scopes.lookup(name) {
            Some((id, _)) => match &this.scopes.bindings[id.0].ty_binding {
                Some(named::TypeBinding::Decl(def)) => Some(def.clone()),
                _ => None,
            },
            None => None,
        };
        self.prelude.error =
            decl(self, "Error").filter(|def| matches!(def.kind, DefKind::Enum { implicit: true }));
        self.prelude.error_message = decl(self, "Error::Message");
        self.prelude.property = decl(self, "Property");
        for name in failure::LANGUAGE_MEMBERS {
            if let Some(def) = decl(self, &format!("Error::{name}")) {
                self.prelude.members.insert(name, def);
            }
        }
        if let Some(error) = &self.prelude.error {
            self.builder.set_error_family(error.mark_number());
        }
        if let Some(debug) = self.prelude.debug.clone() {
            self.prelude_span = self.traits[debug.id()].span;
        }
        self.declare_definitions_in(&statements, Some(&statement_files));
        // The functions a loop pulls with, which are private to their file.
        let private = |this: &Self, name: &str| {
            let scope = this.scopes.scopes.last()?;
            let id = scope
                .private
                .values()
                .find_map(|names| names.get(name).copied())?;
            this.scopes.bindings[id.0].def
        };
        self.prelude.pull_next = private(self, "pullNext");
        self.prelude.pull_stream = private(self, "pullStream");
        self.prelude.collect_items = private(self, "collectItems");
        self.prelude.equal_by_of = private(self, "equalByOf");
        self.prelude.debug_string_of = private(self, "debugStringOf");
        self.prelude.regex_literal = private(self, "regexLiteral");
        self.prelude.regex_interpolated = private(self, "regexInterpolated");
        self.prelude.regex_escape = private(self, "regexEscape");
        self.collect_impls_in(&statements, Some(&statement_files));
        self.in_prelude = false;
        self.switch_file(file);
    }

    fn span(&self, node: &SyntaxNode) -> Span {
        Span::new(self.file, node.text_range())
    }

    fn add(&mut self, kind: NodeKind, span: Span) -> NodeId {
        let fails = self.failing(&kind);
        let node = self.builder.add(kind, span);
        if fails {
            self.builder.set_fails(node, true);
            self.note_fails();
        }
        node
    }

    /// `kind`, an index of a tuple known before the program runs to be in
    /// range, at `span`: it fails only if what it reads does.
    fn add_known_index(&mut self, kind: NodeKind, span: Span) -> NodeId {
        let fails = kind.operands().any(|operand| self.builder.fails(operand));
        let node = self.builder.add(kind, span);
        if fails {
            self.builder.set_fails(node, true);
            self.note_fails();
        }
        node
    }

    /// A new slot of the current body, whose value `node` computes.
    fn slot(&mut self, node: NodeId) -> SlotAt {
        let slot = self.builder.slot(node);
        SlotAt::at(&self.builder, self.builder.depth(), slot)
    }

    /// `slot` as code in the current body refers to it.
    ///
    /// # Panics
    ///
    /// If `slot` is not of the current body or one around it.
    fn slot_ref(&self, slot: SlotAt) -> SlotRef {
        let up = self
            .builder
            .depth()
            .checked_sub(slot.depth)
            .expect("a slot is read only in its body or one inside it");
        assert_eq!(
            self.builder.open_bodies()[slot.depth - 1],
            slot.body,
            "a slot is read only in its body or one inside it"
        );
        SlotRef {
            up: u32::try_from(up).expect("bodies nest fewer than 2 ** 32 deep"),
            slot: slot.slot,
        }
    }

    /// Whether `slot` is of the root of another fragment than the one
    /// being built, and so read through a global.
    fn is_foreign(&self, slot: SlotAt) -> bool {
        self.builder.root_of(slot.body) != self.builder.current_root()
    }

    /// A node that reads `slot`: a top-level declaration of another unit
    /// through a global, as each unit is a fragment of the program.
    fn load(&mut self, slot: SlotAt, span: Span) -> NodeId {
        if self.is_foreign(slot) {
            let global = self.builder.global(slot.body, slot.slot);
            return self.add(NodeKind::Global(global), span);
        }
        let slot = self.slot_ref(slot);
        self.add(NodeKind::Load(slot), span)
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        self.diagnostics
            .push(diagnostic, self.checking_definition());
    }

    /// Notes that checking went deeper than it allows, which is reported.
    /// Met, answering, in another top-level definition this computation
    /// checks, it depends on where that one was checked from, which its
    /// own answer would not say: so this computation gives no answer, and
    /// the program checks the definition where it is used.
    fn too_deep_here(&mut self) {
        if self.answering && self.checking_definition() != self.on_demand.first().copied() {
            self.unanswerable = true;
        }
    }

    /// The innermost top-level definition being checked, if one is, and
    /// no unit's statements are being checked inside it: what they report
    /// is theirs.
    fn checking_definition(&self) -> Option<function::DefId> {
        let floor = self.units_begun_at.last().copied().unwrap_or(0);
        self.on_demand[floor..]
            .iter()
            .rev()
            .copied()
            .find(|id| self.defs[id.0].is_top_level())
    }

    /// Forgets the diagnostics reported after the first `len`.
    fn forget_diagnostics(&mut self, len: usize) {
        drop(self.diagnostics.drain_from(len));
    }

    /// Takes `cost` more of the stack to check `node`, which nests inside
    /// what is being checked; `false`, having reported it once, if that is
    /// more than [`MAX_CHECK_DEPTH`] allows, and then `node` is not checked.
    ///
    /// Checking recurses on the thread's stack. The parser bounds how
    /// deeply expressions nest, but each level of some expressions takes
    /// far more of the stack to check than to parse, so checking keeps a
    /// budget of its own, in units of about a kibibyte of a build without
    /// optimizations: each kind of expression takes what it was measured to.
    fn nest(&mut self, cost: usize, node: &SyntaxNode) -> bool {
        if self.depth + cost <= MAX_CHECK_DEPTH {
            self.depth += cost;
            return true;
        }
        self.too_deep_here();
        if !self.too_deep {
            self.too_deep = true;
            let span = self.span(node);
            self.diagnostics.record(
                Diagnostic::error(TOO_DEEP, span)
                    .with_primary_label("checking it would take too much of the stack")
                    .with_help(
                        "split the expression into smaller parts, as named bindings or definitions",
                    ),
                self.checking_definition(),
                Some(reports::Once::TooDeep),
            );
        }
        false
    }

    /// Reports `node`, written with `what`, which is not built yet.
    fn not_built(&mut self, node: &SyntaxNode, what: &str) -> Typed {
        let span = self.span(node);
        self.report(Diagnostic::error(
            format!("{what} are not available yet"),
            span,
        ));
        Typed::ERROR
    }

    /// The source text in `range`.
    fn text(&self, range: gcsl2_diagnostics::TextRange) -> String {
        use gcsl2_diagnostics::TextRange;

        // Rowan's SyntaxText::slice visits every token under its node.
        // Doing that from the root for each ascription is quadratic.
        // Find the first token by byte, then walk only the ones we need.
        let mut text = String::with_capacity(usize::from(range.len()));
        let mut start = range.start();
        let mut next = None;
        while start < range.end() {
            // next_token can also stop at an empty recovery node.
            let token = next.unwrap_or_else(|| {
                self.source
                    .covering_element(TextRange::at(start, 1.into()))
                    .into_token()
                    .expect("every source byte belongs to a token")
            });
            let span = token.text_range();
            let end = span.end().min(range.end());
            text.push_str(&token.text()[TextRange::new(start, end) - span.start()]);
            start = end;
            if start == range.end() {
                break;
            }
            next = token.next_token();
        }
        text
    }

    /// How to show `ty`, written at `span`: as written, unless that spans
    /// lines.
    fn written_type(&self, ty: &Ty, span: Span) -> String {
        let text = self.text(span.range);
        if text.contains('\n') || text.contains('\r') {
            ty.to_string()
        } else {
            text
        }
    }

    /// `typed` converted to `expected`, if it fits once integers are
    /// converted to floats: an integer where a float is expected becomes
    /// one, and an object loses the fields `expected` does not list. `None`
    /// if it does not fit. See [`convert`].
    fn convert(&mut self, typed: Typed, expected: &Ty, span: Span) -> Option<Typed> {
        let typed = self.settle(typed, expected, span);
        if !typed.ty.fits_converting(expected) {
            return None;
        }
        self.note_fitted(&typed.ty, expected, span);
        Some(self.convert_to(typed, expected, span))
    }

    /// `typed` converted to `expected` as [`convert`](Self::convert) does,
    /// but without losing fields: for a value that replaces a field, which
    /// keeps its own type.
    fn promote(&mut self, typed: Typed, expected: &Ty, span: Span) -> Option<Typed> {
        let typed = self.settle(typed, expected, span);
        if typed.ty.fits(expected) {
            self.note_fitted(&typed.ty, expected, span);
            return Some(typed);
        }
        if !typed.ty.fits_converting(expected) {
            return None;
        }
        let destination = promoted(&typed.ty, expected);
        if !destination.fits(expected) {
            return None;
        }
        self.note_fitted(&typed.ty, expected, span);
        Some(self.convert_to(typed, &destination, span))
    }

    /// Use the same destination to plan the conversion and type its result.
    fn convert_to(&mut self, typed: Typed, expected: &Ty, span: Span) -> Typed {
        let Some(coercion) = self.coercion(&typed.ty, expected, true) else {
            return typed;
        };
        let node = typed.node.map(|node| {
            if let Some(projected) = self.project_branches(node, expected, span) {
                return projected;
            }
            let kind = match coercion {
                // The common case, which needs nothing shared.
                gcsl2_runtime::ir::Coercion::Float
                    if typed.ty.num_kind() == Some(gcsl2_runtime::ir::NumKind::Int) =>
                {
                    NodeKind::IntToFloat(node)
                }
                coercion => NodeKind::Coerce(node, std::sync::Arc::new(coercion)),
            };
            self.add(kind, span)
        });
        Typed {
            node,
            ty: expected.clone(),
        }
    }
}
