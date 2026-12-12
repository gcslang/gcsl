//! What checking learns for tools: symbols, occurrences, types, hints,
//! and implementations, from modules held in memory. See
//! `gcsl2::Analysis`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use gcsl2::diagnostics::{Color, TextRange, TextSize, render};
use gcsl2::{
    Access, Analysis, FileId, HintKind, Jobs, MemoryHost, Options, Role, Sequential, Signature,
    SourceMap, Span, SymbolId, analyze_file, analyze_module, check_file, check_module,
};

/// A host holding `files`, each a path and its text.
fn host(files: &[(&str, &str)]) -> MemoryHost {
    files.iter().fold(MemoryHost::new(), |host, (path, text)| {
        host.with_file(*path, *text)
    })
}

/// The module of `files` at `/proj`, analyzed whole with `jobs`, with its
/// sources, checked to give exactly the diagnostics checking it gives.
fn module_with(files: &[(&str, &str)], jobs: &dyn Jobs) -> Analyzed {
    let mut sources = SourceMap::new();
    let analysis = analyze_module(
        &mut sources,
        Arc::new(host(files)),
        &Options::new(),
        jobs,
        "/proj".as_ref(),
    )
    .expect("a module");
    let checked = check_module(
        &mut SourceMap::new(),
        Arc::new(host(files)),
        &Options::new(),
        &Sequential,
        "/proj".as_ref(),
    )
    .expect("a module");
    assert_eq!(analysis.diagnostics, checked.diagnostics);
    Analyzed { analysis, sources }
}

/// The module of `files` at `/proj`, analyzed whole, which must have no
/// diagnostic.
fn clean(files: &[(&str, &str)]) -> Analyzed {
    let analyzed = module_with(files, &Sequential);
    assert!(
        analyzed.analysis.diagnostics.is_empty(),
        "{}",
        render(
            &analyzed.analysis.diagnostics,
            &analyzed.sources,
            Color::Never
        )
    );
    analyzed
}

/// A module of one file, `/proj/mod.gcsl`, of `text`, analyzed, which must
/// have no diagnostic.
fn one(text: &str) -> Analyzed {
    clean(&[(MOD, text)])
}

/// The path of a module's top file.
const MOD: &str = "/proj/mod.gcsl";

/// An analysis, with the sources its places are in.
struct Analyzed {
    analysis: Analysis,
    sources: SourceMap,
}

impl Analyzed {
    /// The file at `path`.
    fn file(&self, path: &str) -> FileId {
        (0..self.sources.len())
            .map(|index| FileId::from_index(u32::try_from(index).unwrap()))
            .find(|file| self.sources.file(*file).name() == path)
            .unwrap_or_else(|| panic!("no file `{path}`"))
    }

    /// Where `name`, as a whole word, is first in the first `context` in
    /// the file at `path`.
    fn find(&self, path: &str, context: &str, name: &str) -> Span {
        let file = self.file(path);
        let source = self.sources.file(file).text();
        let at = source
            .find(context)
            .unwrap_or_else(|| panic!("no `{context}` in `{path}`"));
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let within = context
            .match_indices(name)
            .map(|(index, _)| index)
            .find(|&index| {
                !word(context[..index].chars().next_back())
                    && !word(context[index + name.len()..].chars().next())
            })
            .unwrap_or_else(|| panic!("no `{name}` in `{context}`"));
        let start = TextSize::try_from(at + within).unwrap();
        Span::new(
            file,
            TextRange::at(start, TextSize::try_from(name.len()).unwrap()),
        )
    }

    /// The symbol named by `name` in the first `context` in `path`, and
    /// how: the occurrence must be exactly the name.
    fn at(&self, path: &str, context: &str, name: &str) -> (SymbolId, Access) {
        let span = self.find(path, context, name);
        let occurrence = self
            .analysis
            .occurrence_at(span.file, span.range.start())
            .unwrap_or_else(|| panic!("nothing named at `{name}` in `{context}`\n{}", self.dump()));
        assert_eq!(
            occurrence.span,
            span,
            "`{name}` in `{context}`\n{}",
            self.dump()
        );
        (occurrence.symbol, occurrence.access)
    }

    /// The symbol named by `name` in the first `context` in `path`.
    fn symbol(&self, path: &str, context: &str, name: &str) -> SymbolId {
        self.at(path, context, name).0
    }

    /// Where each symbol named exactly at `name` in the first `context`
    /// in `path` is first declared, as `shown` shows places, in the order
    /// `occurrences_at` gives them: where go to definition goes.
    fn goes_to(&self, path: &str, context: &str, name: &str) -> Vec<String> {
        let span = self.find(path, context, name);
        self.analysis
            .occurrences_at(span.file, span.range.start())
            .into_iter()
            .filter(|occurrence| occurrence.span == span)
            .map(|occurrence| {
                let symbol = self.analysis.definition(occurrence.symbol);
                self.declared(symbol)
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "nowhere".into())
            })
            .collect()
    }

    /// Whether anything is named where `name` is in `context`.
    fn named(&self, path: &str, context: &str, name: &str) -> bool {
        let span = self.find(path, context, name);
        self.analysis
            .occurrence_at(span.file, span.range.start())
            .is_some_and(|occurrence| occurrence.span == span)
    }

    /// The full type of the expression or name exactly at `name` in
    /// `context`.
    fn ty(&self, path: &str, context: &str, name: &str) -> String {
        let span = self.find(path, context, name);
        self.analysis
            .type_at(span)
            .unwrap_or_else(|| panic!("no type at `{name}` in `{context}`"))
            .full
            .to_string()
    }

    /// Where `span` is, as `file:line:column`.
    fn shown(&self, span: Span) -> String {
        let file = self.sources.file(span.file);
        let start = usize::from(span.range.start());
        let before = &file.text()[..start];
        let line = before.matches('\n').count() + 1;
        let column = start - before.rfind('\n').map_or(0, |at| at + 1) + 1;
        format!("{}:{line}:{column}", file.name())
    }

    /// Where symbol `id` is declared, as `shown` shows places.
    fn declared(&self, id: SymbolId) -> Vec<String> {
        self.analysis
            .symbol(id)
            .declared
            .iter()
            .map(|span| self.shown(*span))
            .collect()
    }

    /// Every occurrence outside the prelude, as text, to read when a test
    /// fails.
    fn dump(&self) -> String {
        let mut out = String::new();
        for index in 0..self.sources.len() {
            let file = FileId::from_index(u32::try_from(index).unwrap());
            if self.sources.file(file).name().starts_with('<') {
                continue;
            }
            for occurrence in self.analysis.occurrences(file) {
                let symbol = self.analysis.symbol(occurrence.symbol);
                let text = &self.sources.file(file).text()[occurrence.span.range];
                out += &format!(
                    "{} `{text}` {:?} -> {} {:?} at {:?}: {:?}\n",
                    self.shown(occurrence.span),
                    occurrence.access,
                    symbol.name,
                    symbol.role,
                    self.declared(occurrence.symbol),
                    symbol.ty.as_ref().map(|ty| &ty.full),
                );
            }
        }
        out
    }

    /// Each inlay hint of the file at `path`, as `line:column kind type`.
    fn hints(&self, path: &str) -> Vec<String> {
        self.analysis
            .inlay_hints(self.file(path))
            .iter()
            .map(|hint| {
                let at = self.shown(hint.at);
                let mut parts = at.rsplitn(3, ':');
                let (column, line) = (parts.next().unwrap(), parts.next().unwrap());
                format!("{line}:{column} {:?} {}", hint.kind, hint.ty.full)
            })
            .collect()
    }
}

#[test]
fn evaluation_explains_how_a_list_is_consumed() {
    use gcsl2::EvaluationKind::*;
    let a = one(r#"
fn check(n: Int): Bool {
    if n == 3 { throw "three" }
    n > 1
}
let xs = [1, 2, 3, 4]
whole = try xs.filter(check) catch []
both = try xs.filter(check)
single = try xs.filter(check).first() catch none
let hits = xs.filter(n => n > 0)
let values = hits.map(n => n * n)
count = values.len()
pair = values.take(2).len()
least = values.sort().first()
even = values.first(n => n % 2 == 0)
"#);
    let explain = |context, name| {
        let at = a.find(MOD, context, name);
        let steps: Vec<_> = a
            .analysis
            .explain_evaluation(at.file, at.range.start())
            .collect();
        assert_eq!(steps.first().map(|step| step.at), Some(at));
        assert!(
            a.analysis
                .explain_evaluation(at.file, at.range.end())
                .eq(steps.iter().copied())
        );
        steps.iter().map(|step| step.kind).collect::<Vec<_>>()
    };
    assert_eq!(explain("both = try", "try"), explain("whole = try", "try"));
    assert_eq!(
        explain("whole = try", "try"),
        [
            Try {
                ordered: false,
                guard: false,
                fallible: true,
                list: true
            },
            FallibleFilter
        ]
    );
    assert_eq!(
        explain("single = try", "try"),
        [
            Try {
                ordered: false,
                guard: false,
                fallible: true,
                list: false
            },
            First,
            FallibleFilter
        ]
    );
    assert_eq!(explain("values.len", "len"), [Length, Map, Filter]);
    assert_eq!(explain("take(2).len", "len"), [Length, Take, Map, Filter]);
    assert_eq!(explain("sort().first", "first"), [First, Sort, Map, Filter]);
    assert_eq!(
        explain("values.first", "first"),
        [FirstMatching, Map, Filter]
    );
}

#[test]
fn evaluation_uses_the_checked_callee_and_order_at_the_call() {
    use gcsl2::EvaluationKind::*;
    let a = one(r#"
extern fn write(text: String) -> {}
fn run(f: () -> {}): {} { f() }
fn filter(): Int { 1 }
fn order() -> {} { run(() => write("now")) }
fn pure(): {} { run(() => {}) }
type Box = {}
impl Box { fn take(n: Int): Int { n } }
calls = [filter(), Box{}.take(2), "hi".len()]
"#);
    let rules: Vec<_> = a
        .analysis
        .evaluations(a.file(MOD))
        .iter()
        .map(|rule| {
            (
                &a.sources.file(rule.at.file).text()[rule.at.range],
                rule.kind,
            )
        })
        .collect();
    assert_eq!(
        rules,
        [
            ("f", ForwardedCallback),
            ("run", OrderedCallback),
            ("write", Ordered)
        ]
    );
}

#[test]
fn evaluation_uses_the_selected_collection_implementation() {
    use gcsl2::EvaluationKind::*;
    let a = one(r#"
fn x(n: Int) -> Int { n }
fn y(k: Int) -> Int { k + 1 }
fn choose(b: Bool) -> List<Int> {
    let xs = [1, 2, 3]
    let f = if b { x } else { y }
    let _unused = xs.map(f)
    xs.map(n => n + 1)
}
"#);
    let rules: Vec<_> = a
        .analysis
        .evaluations(a.file(MOD))
        .iter()
        .map(|rule| rule.kind)
        .collect();
    assert_eq!(rules, [OrderedCallback, Map]);
}

#[test]
fn evaluation_marks_parallel_join_and_cleanup_and_tracks_result_fields() {
    use gcsl2::EvaluationKind::*;
    let a = one(r#"
extern fn finish() -> {}
extern fn fetch() -> Int
fn load() -> Int {
    defer finish()
    let results = parallel { left = fetch(); right = fetch() }
    results.left
}
"#);
    let left = a.symbol(MOD, "left = fetch", "left");
    let used = a.symbol(MOD, "results.left", "left");
    assert_eq!(a.analysis.definition(used), left);
    let rules: Vec<_> = a
        .analysis
        .evaluations(a.file(MOD))
        .iter()
        .map(|rule| {
            (
                &a.sources.file(rule.at.file).text()[rule.at.range],
                rule.kind,
            )
        })
        .collect();
    assert_eq!(
        rules,
        [
            ("defer", Defer),
            ("finish", Ordered),
            ("parallel", Parallel),
            ("fetch", Ordered),
            ("fetch", Ordered)
        ]
    );
    let at = a.find(MOD, "defer finish", "defer");
    let kinds: Vec<_> = a
        .analysis
        .explain_evaluation(at.file, at.range.start())
        .map(|step| step.kind)
        .collect();
    assert_eq!(kinds, [Defer, Ordered]);
}

#[test]
fn evaluation_distinguishes_guard_statements_from_block_results() {
    use gcsl2::EvaluationKind::*;
    let a = one(r#"
fn check(n: Int): {} { assert n > 0; {} }
fn guarded(n: Int): Int {
    check(n)
    if n == 1 { check(n); {} }
    try check(n) catch {}
    1
}
fn result(n: Int): {} { check(n) }
"#);
    let rules: Vec<_> = a
        .analysis
        .evaluations(a.file(MOD))
        .iter()
        .map(|rule| {
            (
                &a.sources.file(rule.at.file).text()[rule.at.range],
                rule.kind,
            )
        })
        .collect();
    assert_eq!(
        rules,
        [
            ("assert", Guard),
            ("check", UnitGuard),
            ("if", ControlGuard),
            ("check", UnitGuard),
            (
                "try",
                Try {
                    ordered: false,
                    guard: true,
                    fallible: true,
                    list: false
                }
            )
        ]
    );
}

#[test]
fn locals_and_shadowing() {
    let a = one("x = 1
fn shadow(): String {
    let x = \"inner\"
    let y = x
    y
}
fn outer(): Int { x + 1 }
");
    let (field, access) = a.at(MOD, "x = 1", "x");
    assert_eq!(access, Access::Declaration);
    let (local, access) = a.at(MOD, "let x", "x");
    assert_eq!(access, Access::Declaration);
    assert_ne!(field, local, "the local hides the field");
    assert_eq!(a.at(MOD, "let y = x", "x"), (local, Access::Read));
    assert_eq!(a.at(MOD, "{ x + 1", "x"), (field, Access::Read));
    assert_eq!(a.analysis.symbol(field).role, Role::Field);
    assert_eq!(a.analysis.symbol(local).role, Role::Local);
    assert_eq!(a.declared(local), ["/proj/mod.gcsl:3:9"]);
    // Every occurrence of the local, in order: for highlighting.
    let file = a.file(MOD);
    let found: Vec<(String, Access)> = a
        .analysis
        .occurrences_of(file, local)
        .map(|occurrence| (a.shown(occurrence.span), occurrence.access))
        .collect();
    assert_eq!(
        found,
        [
            ("/proj/mod.gcsl:3:9".to_owned(), Access::Declaration),
            ("/proj/mod.gcsl:4:13".to_owned(), Access::Read),
        ]
    );
    // A symbol's type, in full, and widened as signature help shows it.
    let ty = a.analysis.symbol(local).ty.clone().expect("a type");
    assert_eq!((&*ty.full, &*ty.widened), ("\"inner\"", "String"));
    assert_eq!(a.ty(MOD, "{ x + 1", "x + 1"), "Int");
    // A cursor just after a name is on it.
    let span = a.find(MOD, "let y = x", "x");
    let occurrence = a
        .analysis
        .occurrence_at(file, span.range.end())
        .expect("on it");
    assert_eq!(occurrence.span, span);
    // Inferred types, where the code writes none.
    assert_eq!(
        a.hints(MOD),
        [
            "1:2 Binding 1",
            "3:10 Binding \"inner\"",
            "4:10 Binding \"inner\""
        ]
    );
}

#[test]
fn a_comment_above_a_path_documents_the_name_declared_at_its_end() {
    let a = one("# Compiles a recipe.
fn tools.build(`source file`: String): String { `source file` }
# A version.
tools.version = 1
# A library.
type tools.Library = { name: String }
# Job status.
type Status = enum
# Finished.
type Status :: Done = { count: Int }
# A compiler.
`build tool` = 42
# Looks up a version.
fn `my tools`.`read.1`(): Int { 1 }
# An alias.
type `the type` = Int");
    for (written, name, doc) in [
        ("tools", "tools", None),
        ("tools.build", "build", Some("Compiles a recipe.")),
        ("tools.version", "version", Some("A version.")),
        ("tools.Library", "Library", Some("A library.")),
        ("Status", "Status", Some("Job status.")),
        ("Status :: Done", "Done", Some("Finished.")),
        ("`build tool`", "`build tool`", Some("A compiler.")),
        ("`my tools`", "`my tools`", None),
        (
            "`my tools`.`read.1`",
            "`read.1`",
            Some("Looks up a version."),
        ),
        ("`the type`", "`the type`", Some("An alias.")),
    ] {
        let symbol = a.analysis.symbol(a.symbol(MOD, written, name));
        assert_eq!(symbol.written_name(&a.sources), Some(written));
        assert_eq!(symbol.documentation.as_deref(), doc, "{written}");
    }
    let param = a
        .analysis
        .symbol(a.symbol(MOD, "`source file`:", "`source file`"));
    assert_eq!(param.documentation, None);
}

#[test]
fn a_comment_above_a_wide_record_only_documents_the_binding() {
    let fields = (0..256)
        .map(|i| format!("field{i} = {i}"))
        .collect::<Vec<_>>()
        .join("; ");
    let a = one(&format!(
        "# Package metadata.\r\npackage = {{ {fields} }}\r\n"
    ));
    let package = a.symbol(MOD, "package =", "package");
    assert_eq!(
        a.analysis.symbol(package).documentation.as_deref(),
        Some("Package metadata.")
    );
    for i in 0..256 {
        let name = format!("field{i}");
        let span = a.find(MOD, &format!("{name} = {i}"), &name);
        let field = a
            .analysis
            .occurrence_at(span.file, span.range.start())
            .unwrap();
        let symbol = a.analysis.symbol(field.symbol);
        assert_eq!(symbol.documentation, None);
        assert_eq!(
            a.analysis.type_at(span).unwrap().full.as_ref(),
            i.to_string()
        );
    }
}

#[test]
fn a_property_is_declared_with_a_role_of_its_own() {
    let a = one("property timeout(seconds: Int)\nheld = timeout");
    let declared = a.symbol(MOD, "property timeout", "timeout");
    let (used, access) = a.at(MOD, "held = timeout", "timeout");
    assert_eq!(access, Access::Read);
    assert_eq!(a.analysis.definition(used), declared);
    assert_eq!(a.analysis.symbol(declared).role, Role::Property);
    // Put on a declaration, it is read there, and so is a constant its
    // arguments name.
    let a = one(
        "property timeout(seconds: Int)\nlet limit = 30\n#[timeout(limit)] fn f(): Int { 1 }\nheld = f()",
    );
    let declared = a.symbol(MOD, "property timeout", "timeout");
    let (used, _) = a.at(MOD, "#[timeout", "timeout");
    assert_eq!(a.analysis.definition(used), declared);
    let limit = a.symbol(MOD, "let limit", "limit");
    let (used, access) = a.at(MOD, "(limit)", "limit");
    assert_eq!(access, Access::Read);
    assert_eq!(a.analysis.definition(used), limit);
}

#[test]
fn kind_names_and_definition_names_have_separate_targets_even_through_imports() {
    let lib = "/proj/lib/tools.gcsl";
    let a = clean(&[
        (
            lib,
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots(port: Int) { port }",
        ),
        (
            MOD,
            "import lib\nimport test@boots from lib\nresult = test@boots(42)\nother = lib.test@boots(81)",
        ),
    ]);
    let kind = a.symbol(lib, "defkind test", "test");
    let boots = a.symbol(lib, "test boots", "boots");
    assert_eq!(a.symbol(lib, "test boots", "test"), kind);
    for context in ["import test@boots", "test@boots(42)", "lib.test@boots(81)"] {
        let (head, _) = a.at(MOD, context, "test");
        let (name, access) = a.at(MOD, context, "boots");
        assert_eq!(a.analysis.definition(head), kind);
        assert_eq!(a.analysis.definition(name), boots);
        assert_eq!(
            access,
            if context.starts_with("import") {
                Access::Declaration
            } else {
                Access::Call
            }
        );
    }
    let calls = a.analysis.calls(a.file(MOD));
    assert_eq!(calls.len(), 2);
    for call in calls {
        assert_eq!(a.analysis.definition(call.symbol.unwrap()), boots);
        assert_eq!(call.signature.params[0].name.as_deref(), Some("port"));
    }
}

#[test]
fn an_enum_keyed_reference_uses_the_member_in_the_definitions_head() {
    let lib = "/proj/lib/kinds.gcsl";
    let a = clean(&[
        (
            lib,
            "type Toolchain = enum { [String]: String }\ntype Toolchain::C = { cc: String }\ndefkind Toolchain<T: Toolchain>(name: String, _member: Type<T>, body: Thunk<Int>): String { \"{name}={body()}\" }\nToolchain::C gcc() { 1 }",
        ),
        (
            MOD,
            "import Toolchain::C@gcc from lib\nresult = Toolchain::C@gcc()",
        ),
    ]);
    let family = a.symbol(lib, "type Toolchain =", "Toolchain");
    let member = a.symbol(lib, "type Toolchain::C", "C");
    let gcc = a.symbol(lib, "Toolchain::C gcc", "gcc");
    for context in ["import Toolchain::C@gcc", "Toolchain::C@gcc()"] {
        for (name, expected) in [("Toolchain", family), ("C", member), ("gcc", gcc)] {
            assert_eq!(
                a.analysis.definition(a.symbol(MOD, context, name)),
                expected
            );
        }
    }
}

#[test]
fn a_definition_read_from_a_spread_object_keeps_both_symbols() {
    let a = one(
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nlet suite = { test boots(port: Int) { port } }\nlet copy = { ...suite }\nresult = copy.test@boots(42)",
    );
    let kind = a.symbol(MOD, "defkind test", "test");
    let boots = a.symbol(MOD, "test boots", "boots");
    assert_eq!(a.at(MOD, "copy.test@boots", "test"), (kind, Access::Read));
    assert_eq!(a.at(MOD, "copy.test@boots", "boots"), (boots, Access::Call));
}

#[test]
fn a_definition_keeps_its_kind_and_written_properties_in_source_order() {
    let a = one(r#"property repeated tag(label: String)
defkind test<R>(_name: String, body: () -> R) -> R { body() }
# Checks a boot.
#[tag("boot")]
#[tag(label = "fast")] test boots() { 1 }
held = test@boots"#);
    let tag = a
        .analysis
        .symbol(a.symbol(MOD, "property repeated tag", "tag"));
    assert!(tag.repeated());
    assert_eq!(
        tag.signature.as_ref().unwrap().params[0].name.as_deref(),
        Some("label")
    );
    let boots = a.analysis.symbol(a.symbol(MOD, "test boots", "boots"));
    assert_eq!(boots.role, Role::Function);
    assert_eq!(boots.kind(), Some(a.find(MOD, "test boots", "test")));
    assert_eq!(boots.documentation.as_deref(), Some("Checks a boot."));
    let written: Vec<_> = boots
        .properties()
        .iter()
        .map(|span| &a.sources.file(span.file).text()[span.range])
        .collect();
    assert_eq!(written, [r#"#[tag("boot")]"#, r#"#[tag(label = "fast")]"#]);
}

#[test]
fn a_property_supplies_signature_help_including_defaults_and_named_arguments() {
    for args in ["‸", "seconds = ‸20"] {
        let text = format!("import lib\n#[lib.timeout({args})] fn main() {{ 1 }}");
        let help = help_in(
            &[
                (MOD, &text),
                ("/proj/lib/a.gcsl", "property timeout(seconds: Int = 30)"),
            ],
            MOD,
        )
        .expect("a property use");
        assert!(help.starts_with("timeout([seconds: Int = 30])"), "{help}");
    }
}

#[test]
fn signature_help_while_typing_an_unattached_property_keeps_the_same_errors() {
    for text in [
        "property timeout(seconds: Int)\n#[timeout(‸",
        "property timeout(seconds: Int)\nfn run() { #[timeout(‸",
        "import lib\n#[lib.timeout(‸",
        "import timeout from lib\n#[timeout(‸",
    ] {
        let help = help_in(
            &[
                (MOD, text),
                ("/proj/lib/tool.gcsl", "property timeout(seconds: Int)"),
            ],
            MOD,
        );
        assert!(
            help.as_ref()
                .is_some_and(|h| h.starts_with("timeout([seconds: Int])")),
            "{text}: {help:?}"
        );
    }
}

#[test]
fn a_primitive_has_the_facts_of_a_function() {
    let a = one(r#"# Counts code points in text.
extern "builtin" fn stringLength(text: String): Int
size = stringLength("hello")"#);
    let declared = a.symbol(MOD, "fn stringLength", "stringLength");
    let (used, access) = a.at(MOD, "size = stringLength", "stringLength");
    assert_eq!(access, Access::Call);
    assert_eq!(a.analysis.definition(used), declared);
    let symbol = a.analysis.symbol(declared);
    assert_eq!(symbol.role, Role::Function);
    assert_eq!(
        symbol.documentation.as_deref(),
        Some("Counts code points in text.")
    );
    assert!(symbol.signature.is_some());
}

#[test]
fn definitions_and_their_signatures() {
    let a = one("# Bumps a version.
# By one, unless told otherwise.
fn bump(v: Version, by: Int = 1): Version { { major = v.major; minor = v.minor + by } }

type Version = { major: Int; minor: Int }
fn twice(f: (Int): Int, n: Int) { f(f(n)) }
fn fails(n: Int): Int { if n < 0 { throw \"negative\" }; n }
z = twice((k) => k + 1, bump({ major = 1; minor = 2 }).minor) + fails(1)
");
    let bump = a.symbol(MOD, "fn bump", "bump");
    let symbol = a.analysis.symbol(bump);
    assert_eq!(symbol.role, Role::Function);
    assert_eq!(
        symbol.documentation.as_deref(),
        Some("Bumps a version.\nBy one, unless told otherwise.")
    );
    let signature = symbol.signature.as_ref().expect("a signature");
    let params: Vec<String> = signature
        .params
        .iter()
        .map(|param| {
            format!(
                "{}: {} {:?} {}",
                param.name.as_deref().unwrap_or("?"),
                param.ty.full,
                param.default.as_deref(),
                param.has_default
            )
        })
        .collect();
    assert_eq!(
        params,
        ["v: Version None false", "by: Int Some(\"1\") true"]
    );
    assert_eq!(&*signature.result.full, "Version");
    assert!(!signature.ordered);
    assert!(signature.throws.is_none());
    let fails = a.analysis.symbol(a.symbol(MOD, "fn fails", "fails"));
    let throws = fails
        .signature
        .as_ref()
        .and_then(|signature| signature.throws.as_ref())
        .expect("it throws");
    assert_eq!(&*throws.errors, "Error::Message");
    // A call, and the parameter its argument is read through.
    assert_eq!(a.at(MOD, "bump({", "bump"), (bump, Access::Call));
    let f = a.symbol(MOD, "fn twice(f", "f");
    assert_eq!(a.analysis.symbol(f).role, Role::Parameter);
    assert_eq!(a.at(MOD, "{ f(f(n)) }", "f"), (f, Access::Call));
    // A parameter of a declared type has it as its type's definition.
    let v = a.symbol(MOD, "bump(v", "v");
    let version = a.symbol(MOD, "type Version", "Version");
    assert_eq!(a.analysis.type_definition(v), Some(version));
    assert_eq!(a.analysis.symbol(version).role, Role::Type);
    // Inferred: the fields of objects written out, `twice`'s result, `z`,
    // and the lambda's parameter and result.
    assert_eq!(
        a.hints(MOD),
        [
            "3:52 Binding Int",
            "3:69 Binding Int",
            "6:32 Result Int",
            "8:2 Binding Int",
            "8:13 Parameter Int",
            "8:14 Result Int",
            "8:37 Binding 1",
            "8:48 Binding 2",
        ]
    );
}

/// An `extern fn` is a definition and an `extern type` a type, to tools
/// as to code: with their roles, signatures and documentation, and found
/// where they are used.
#[test]
fn extern_declarations_are_symbols() {
    let a = one("# A virtual machine.
extern type Vm

# Boots a machine.
extern fn boot(image: String, cpus: Int = 1) -> Vm throws Error::BootFailed
type Error::BootFailed = { reason: String }
type Writer = trait { fn write(text: String) -> {} }
impl Writer for Vm {
    # Writes to its console.
    extern fn write(text: String) -> {}
}
fn start(image: String) -> Vm { boot(image, cpus = 2) }
");
    let vm = a.symbol(MOD, "extern type Vm", "Vm");
    let symbol = a.analysis.symbol(vm);
    assert_eq!(symbol.role, Role::Type);
    assert_eq!(symbol.documentation.as_deref(), Some("A virtual machine."));
    let boot = a.symbol(MOD, "extern fn boot", "boot");
    let symbol = a.analysis.symbol(boot);
    assert_eq!(symbol.role, Role::Function);
    assert_eq!(symbol.documentation.as_deref(), Some("Boots a machine."));
    let signature = symbol.signature.as_ref().expect("a signature");
    let params: Vec<String> = signature
        .params
        .iter()
        .map(|param| {
            format!(
                "{}: {} {:?}",
                param.name.as_deref().unwrap_or("?"),
                param.ty.full,
                param.default.as_deref(),
            )
        })
        .collect();
    assert_eq!(params, ["image: String None", "cpus: Int Some(\"1\")"]);
    assert_eq!(&*signature.result.full, "Vm");
    assert!(signature.ordered);
    let throws = signature.throws.as_ref().expect("it throws");
    assert_eq!(&*throws.errors, "Error::BootFailed");
    assert_eq!(a.at(MOD, "{ boot(image", "boot"), (boot, Access::Call));
    assert_eq!(
        a.at(MOD, "start(image: String) -> Vm", "Vm"),
        (vm, Access::Read)
    );
    let write = a.symbol(MOD, "extern fn write", "write");
    let symbol = a.analysis.symbol(write);
    assert_eq!(symbol.role, Role::Method);
    assert_eq!(
        symbol.documentation.as_deref(),
        Some("Writes to its console.")
    );
    assert!(symbol.signature.as_ref().expect("a signature").ordered);
}

#[test]
fn fields_of_declared_types_and_of_blocks() {
    let a = one("type Size = {
    # How wide.
    width: Int
    height: Int
}
fn area(s: Size): Int { s.width * s.height }
let loose = { width = 2 }
w = loose.width
box = { inner = 1; outer = inner + 1 }
");
    // A field a type declaration writes is declared there.
    let (width, access) = a.at(MOD, "    width: Int", "width");
    assert_eq!(access, Access::Declaration);
    let symbol = a.analysis.symbol(width);
    assert_eq!(symbol.role, Role::Field);
    assert_eq!(symbol.documentation.as_deref(), Some("How wide."));
    assert_eq!(symbol.ty.as_ref().map(|ty| &*ty.full), Some("Int"));
    assert_eq!(a.at(MOD, "s.width", "width"), (width, Access::Read));
    // A field of a block's own object is a binding of the block.
    let inner = a.symbol(MOD, "{ inner = 1", "inner");
    assert_eq!(a.at(MOD, "outer = inner", "inner"), (inner, Access::Read));
    // A field read from a value of a structural type is the field where
    // the value's was written.
    let written = a.symbol(MOD, "{ width = 2 }", "width");
    assert_eq!(a.at(MOD, "loose.width", "width"), (written, Access::Read));
    assert_eq!(a.ty(MOD, "loose.width", "loose.width"), "2");
}

#[test]
fn methods_traits_and_their_implementations() {
    let a = one("type Shape = trait {
    fn area(): Int
    fn describe(): String { \"a shape\" }
}
type Square = { side: Int }
type Circle = distinct { r: Int }
impl Shape for Square { fn area(): Int { this.side * this.side } }
impl Shape for Circle { fn area(): Int { 3 } }
impl Square {
    fn grow(): Square { { side = this.side + 1 } }
    static fn unit(): Square { { side = 1 } }
}
fn total(s: Shape): Int { s.area() }
a = Square.unit().grow().area()
d = Circle{ { r = 1 } }.describe()
");
    let shape = a.symbol(MOD, "type Shape", "Shape");
    let square = a.symbol(MOD, "type Square", "Square");
    assert_eq!(a.analysis.symbol(shape).role, Role::Trait);
    // A trait's member, called on a value whose type is the trait.
    let member = a.symbol(MOD, "    fn area(): Int\n", "area");
    assert_eq!(a.analysis.symbol(member).role, Role::Method);
    assert_eq!(a.at(MOD, "s.area()", "area"), (member, Access::Call));
    // A method of one `impl`, found while checking.
    let square_area = a.symbol(MOD, "for Square { fn area", "area");
    assert_eq!(
        a.at(MOD, "grow().area()", "area"),
        (square_area, Access::Call)
    );
    let grow = a.symbol(MOD, "fn grow", "grow");
    assert_eq!(a.analysis.symbol(grow).role, Role::Method);
    assert_eq!(a.at(MOD, ".grow()", "grow"), (grow, Access::Call));
    let unit = a.symbol(MOD, "static fn unit", "unit");
    assert_eq!(a.analysis.symbol(unit).role, Role::StaticFunction);
    assert_eq!(a.at(MOD, "Square.unit", "unit"), (unit, Access::Call));
    assert_eq!(a.at(MOD, "a = Square", "Square"), (square, Access::Read));
    // A default method.
    let describe = a.symbol(MOD, "fn describe", "describe");
    assert_eq!(
        a.at(MOD, ".describe()", "describe"),
        (describe, Access::Call)
    );
    // `this` reads a field of the `impl`'s type.
    let side = a.symbol(MOD, "{ side: Int }", "side");
    assert_eq!(a.symbol(MOD, "this.side * this", "side"), side);
    assert_eq!(a.ty(MOD, "{ this.side * ", "this"), "This");
    // Implementations: of a trait, its `impl`s; of a member, the methods
    // that implement it; of a type, its `impl`s.
    let shown = |found: Vec<gcsl2::Implementation>| -> Vec<String> {
        found.iter().map(|found| a.shown(found.span)).collect()
    };
    assert_eq!(
        shown(a.analysis.implementations(shape)),
        ["/proj/mod.gcsl:7:1", "/proj/mod.gcsl:8:1"]
    );
    assert_eq!(
        shown(a.analysis.implementations(member)),
        ["/proj/mod.gcsl:7:28", "/proj/mod.gcsl:8:28"]
    );
    assert_eq!(
        a.analysis.implementations(member)[0].method,
        Some(square_area)
    );
    assert_eq!(
        shown(a.analysis.implementations(square)),
        ["/proj/mod.gcsl:7:1", "/proj/mod.gcsl:9:1"]
    );
    assert!(a.analysis.implementations(grow).is_empty());
}

#[test]
fn a_trait_with_type_parameters_and_its_impls() {
    let a = one("type Source<Item> = trait {
    fn first(): Item
    fn both(): [Item, Item] { [this.first(), this.first()] }
}
type Counter = distinct Int
type Pair<T> = distinct { a: T; b: T }
impl Source<Int> for Counter { fn first(): Int { this + 1 } }
impl<T> Source<T> for Pair<T> { fn first(): T { this.a } }
fn take<V>(s: Source<V>): V { s.first() }
n = take(Counter{ 1 })
");
    let item = a.symbol(MOD, "Source<Item>", "Item");
    assert_eq!(a.analysis.symbol(item).role, Role::TypeParameter);
    assert_eq!(a.at(MOD, "fn first(): Item", "Item"), (item, Access::Read));
    assert_eq!(a.at(MOD, "[Item, Item]", "Item"), (item, Access::Read));
    // An `impl`'s type parameter, in its trait's arguments and its methods.
    let t = a.symbol(MOD, "impl<T>", "T");
    assert_eq!(a.at(MOD, "Source<T> for", "T"), (t, Access::Read));
    assert_eq!(a.at(MOD, "fn first(): T", "T"), (t, Access::Read));
    let source = a.symbol(MOD, "type Source", "Source");
    assert_eq!(a.analysis.symbol(source).role, Role::Trait);
    assert_eq!(
        a.at(MOD, "impl Source<Int>", "Source"),
        (source, Access::Read)
    );
    let shown: Vec<String> = a
        .analysis
        .implementations(source)
        .iter()
        .map(|found| a.shown(found.span))
        .collect();
    assert_eq!(shown, ["/proj/mod.gcsl:7:1", "/proj/mod.gcsl:8:1"]);
    // A member called through a use of the trait, and its argument
    // inferred through an `impl`.
    let member = a.symbol(MOD, "    fn first(): Item", "first");
    assert_eq!(a.at(MOD, "s.first()", "first"), (member, Access::Call));
    assert_eq!(
        a.ty(MOD, "n = take(Counter{ 1 })", "take(Counter{ 1 })"),
        "Int"
    );
}

#[test]
fn an_impl_of_a_behavior_trait() {
    let a = one("type Version = distinct String
impl Comparable for Version {
    fn compare(other: Version): Int { (this: String).len() - (other: String).len() }
}
fn newer(a: Version, b: Version): Bool { a.compare(b) > 0 }
r = newer(Version{ \"1.10\" }, Version{ \"1.2\" })
");
    let compare = a.symbol(MOD, "fn compare", "compare");
    assert_eq!(a.analysis.symbol(compare).role, Role::Method);
    assert_eq!(
        a.at(MOD, "a.compare(b)", "compare"),
        (compare, Access::Call)
    );
    let comparable = a.symbol(MOD, "impl Comparable", "Comparable");
    assert_eq!(a.analysis.symbol(comparable).role, Role::Trait);
    let shown: Vec<String> = a
        .analysis
        .implementations(comparable)
        .iter()
        .map(|found| a.shown(found.span))
        .filter(|place| place.starts_with(MOD))
        .collect();
    assert_eq!(shown, ["/proj/mod.gcsl:2:1"]);
}

#[test]
fn generics_and_type_parameters() {
    let a = one("fn first<T>(xs: List<T>): T { xs[0] }
type Box<V> = { value: V }
n = first([1, 2])
b: Box<Int> = { value = 1 }
v = b.value
");
    let t = a.symbol(MOD, "first<T>", "T");
    assert_eq!(a.analysis.symbol(t).role, Role::TypeParameter);
    assert_eq!(a.at(MOD, "List<T>", "T"), (t, Access::Read));
    assert_eq!(a.at(MOD, "): T {", "T"), (t, Access::Read));
    let first = a.analysis.symbol(a.symbol(MOD, "fn first", "first"));
    let signature = first.signature.as_ref().expect("a signature");
    assert_eq!(signature.type_params.len(), 1);
    assert_eq!(&*signature.type_params[0], "T");
    assert_eq!(a.ty(MOD, "n = first([1, 2])", "first([1, 2])"), "1 | 2");
    let value = a.symbol(MOD, "{ value: V }", "value");
    assert_eq!(a.at(MOD, "b.value", "value"), (value, Access::Read));
    assert_eq!(a.ty(MOD, "v = b.value", "b.value"), "Int");
    let boxed = a.symbol(MOD, "type Box", "Box");
    assert_eq!(a.at(MOD, "b: Box", "Box"), (boxed, Access::Read));
    assert_eq!(
        a.analysis.type_definition(a.symbol(MOD, "b: Box", "b")),
        Some(boxed)
    );
}

#[test]
fn enums_their_members_and_narrowing() {
    let a = one("type Shape = enum
type Shape::Square = { side: Int }
type Problem = enum implicit { reason: String }
fn area(s: Shape): Int { match s { Shape::Square => s.side * s.side; Any => 0 } }
fn check(n: Int) { if n == 0 { Problem::Zero{ reason = \"zero\" } } else { none } }
fn explain(n: Int): String {
    let r = check(n)
    match r { Problem::Zero => r.reason; None => \"fine\" }
}
fn pick(x: Int | String): Int { if x is Int { x + 1 } else { 0 } }
");
    let shape = a.symbol(MOD, "type Shape =", "Shape");
    assert_eq!(a.analysis.symbol(shape).role, Role::Enum);
    // A member's declaration is where its own name is written.
    let square = a.symbol(MOD, "type Shape::Square", "Square");
    assert_eq!(&*a.analysis.symbol(square).name, "Shape::Square");
    assert_eq!(a.analysis.symbol(square).role, Role::EnumMember);
    assert_eq!(
        a.at(MOD, "{ Shape::Square =>", "Shape"),
        (shape, Access::Read)
    );
    assert_eq!(
        a.at(MOD, "Shape::Square => s", "Square"),
        (square, Access::Read)
    );
    // A member of an implicit enum, made by making one, is one symbol
    // wherever it is named, and declared nowhere.
    let zero = a.symbol(MOD, "Problem::Zero{", "Zero");
    assert_eq!(a.symbol(MOD, "Problem::Zero =>", "Zero"), zero);
    let symbol = a.analysis.symbol(zero);
    assert_eq!(symbol.role, Role::EnumMember);
    assert!(symbol.declared.is_empty());
    // Narrowing: the type at a place differs from the declared one.
    let s = a.analysis.symbol(a.symbol(MOD, "area(s", "s"));
    assert_eq!(s.ty.as_ref().map(|ty| &*ty.full), Some("Shape"));
    assert_eq!(a.ty(MOD, "=> s.side", "s"), "Shape::Square");
    let x = a.analysis.symbol(a.symbol(MOD, "pick(x", "x"));
    assert_eq!(x.ty.as_ref().map(|ty| &*ty.full), Some("Int | String"));
    assert_eq!(a.ty(MOD, "{ x + 1 }", "x"), "Int");
    assert_eq!(a.ty(MOD, "=> r.reason", "r"), "Problem::Zero");
}

#[test]
fn type_definition_follows_imported_values_through_reexports() {
    const LIB: &str = "/proj/lib/api.gcsl";
    const RELAY: &str = "/proj/relay/mods.gcsl";
    let a = clean(&[
        (
            MOD,
            "import item from lib\nimport maybe from relay\nfirst = item\nsecond = maybe",
        ),
        (
            LIB,
            "type Box = { value: Int }\nitem = Box{ value = 2 }\nmaybe: Box | none = none",
        ),
        (RELAY, "export maybe from lib"),
    ]);
    let boxed = a.symbol(LIB, "type Box", "Box");
    for symbol in [
        a.symbol(MOD, "first = item", "item"),
        a.symbol(MOD, "second = maybe", "maybe"),
        a.symbol(RELAY, "export maybe", "maybe"),
    ] {
        assert_eq!(a.analysis.symbol(symbol).role, Role::ImportedName);
        assert_eq!(a.analysis.type_definition(symbol), Some(boxed));
    }
}

#[test]
fn an_export_of_a_value_has_a_target_before_any_use() {
    const LIB: &str = "/proj/lib/api.gcsl";
    const RELAY: &str = "/proj/relay/api.gcsl";
    let a = clean(&[
        (MOD, "export * from relay"),
        (LIB, "type Box = { value: Int }\nitem = Box{ value = 2 }"),
        (RELAY, "export item as exposed from lib"),
        (
            "/proj/outer/api.gcsl",
            "export exposed as current from relay",
        ),
    ]);
    let item = a.symbol(LIB, "item =", "item");
    let boxed = a.symbol(LIB, "type Box", "Box");
    for symbol in [
        a.symbol(RELAY, "as exposed", "exposed"),
        a.symbol("/proj/outer/api.gcsl", "as current", "current"),
    ] {
        assert_eq!(a.analysis.definition(symbol), item);
        assert_eq!(a.analysis.type_definition(symbol), Some(boxed));
    }
}

#[test]
fn an_unread_local_import_resolves_before_unit_scopes_are_released() {
    const LIB: &str = "/proj/lib/api.gcsl";
    for source in [
        "a = { import item from lib; b = 1 }",
        "a = { import item from lib; b = }",
        "fn f() { import item from lib; 1 }",
    ] {
        let a = module_with(&[(MOD, source), (LIB, "item = 2")], &Sequential);
        let import = a.symbol(MOD, "import item", "item");
        let target = a.symbol(LIB, "item = 2", "item");
        assert_eq!(a.analysis.definition(import), target, "{source}");
    }
}

#[test]
fn a_cycle_of_exports_does_not_invent_a_definition() {
    const LEFT: &str = "/proj/left/api.gcsl";
    const RIGHT: &str = "/proj/right/api.gcsl";
    let a = module_with(
        &[
            (MOD, ""),
            (LEFT, "export item from right"),
            (RIGHT, "export item from left"),
        ],
        &Sequential,
    );
    for path in [LEFT, RIGHT] {
        let alias = a.symbol(path, "export item", "item");
        assert_eq!(a.analysis.definition(alias), alias);
        assert_eq!(a.analysis.type_definition(alias), None);
    }
}

#[test]
fn a_qualified_enum_member_identifies_its_family_and_member_separately() {
    const UTIL: &str = "/proj/util/a.gcsl";
    let a = clean(&[
        (
            UTIL,
            "type Shape = enum\ntype Shape::Circle = { radius: Int }",
        ),
        ("/proj/api/a.gcsl", "export util as `under space`"),
        (
            MOD,
            "import api
type Shape = enum
type Shape::Circle = { diameter: Int }
value: api.`under space`.Shape::Circle = api.`under space`.Shape::Circle{ radius = 1 }",
        ),
    ]);
    let shape = a.symbol(UTIL, "type Shape =", "Shape");
    let circle = a.symbol(UTIL, "type Shape::Circle", "Circle");
    assert_ne!(shape, a.symbol(MOD, "type Shape =", "Shape"));
    for context in [
        "value: api.`under space`.Shape::Circle",
        "= api.`under space`.Shape::Circle{",
    ] {
        assert_eq!(a.at(MOD, context, "Shape"), (shape, Access::Read));
        assert_eq!(a.at(MOD, context, "Circle"), (circle, Access::Read));
    }
}

#[test]
fn qualified_generic_type_paths_resolve_through_aliases_and_reexports() {
    const UTIL: &str = "/proj/util/a.gcsl";
    let a = clean(&[
        (UTIL, "type Pair<T> = distinct { left: T; right: T }"),
        (
            "/proj/api/a.gcsl",
            "export util\nexport Pair as Duo from util",
        ),
        (
            MOD,
            "import api as lib
import util
fn left(pair: lib.Duo<Int>): Int { pair.left }
value: util.Pair<Int> = lib.util.Pair<Int>{ left = 1; right = 2 }
nested = lib.Duo<List<Int>>{ left = [1]; right = [2] }
same = util.Pair<Int> == lib.Duo<Int>",
        ),
    ]);
    let pair = a.symbol(UTIL, "type Pair", "Pair");
    for (context, name) in [
        ("pair: lib.Duo", "Duo"),
        ("value: util.Pair", "Pair"),
        ("lib.util.Pair", "Pair"),
        ("lib.Duo<List", "Duo"),
        ("same = util.Pair", "Pair"),
        ("== lib.Duo", "Duo"),
    ] {
        let symbol = a.symbol(MOD, context, name);
        assert_eq!(a.analysis.definition(symbol), pair, "{context}");
    }
    for (context, name) in [
        ("pair: lib.Duo", "pair"),
        ("value: util.Pair", "value"),
        ("nested =", "nested"),
    ] {
        assert_eq!(
            a.analysis.type_definition(a.symbol(MOD, context, name)),
            Some(pair),
            "{context}"
        );
    }
}

#[test]
fn an_import_reads_the_shared_name_and_declares_the_alias() {
    const LIB: &str = "/proj/lib/api.gcsl";
    const RELAY: &str = "/proj/relay/api.gcsl";
    let a = clean(&[
        (LIB, "item = 2"),
        (RELAY, "export item as shown from lib"),
        ("/proj/all/api.gcsl", "export * from relay"),
        (
            MOD,
            "import lib as pkg\nimport shown as value from all\nresult = value + pkg.item",
        ),
    ]);
    let item = a.symbol(LIB, "item = 2", "item");
    let shown = a.symbol(RELAY, "as shown", "shown");
    let value = a.symbol(MOD, "as value", "value");
    assert_eq!(a.at(RELAY, "export item", "item"), (item, Access::Read));
    assert_eq!(a.at(MOD, "import shown", "shown"), (shown, Access::Read));
    assert_eq!(a.at(MOD, "as value", "value"), (value, Access::Declaration));
    assert_eq!(a.at(MOD, "value + pkg", "value"), (value, Access::Read));
    assert_eq!(a.analysis.definition(value), item);
    let file = a.file(MOD);
    assert_eq!(a.analysis.occurrences_of(file, value).count(), 2);
    assert_eq!(a.analysis.occurrences_of(file, shown).count(), 1);
    assert_eq!(a.analysis.occurrences_of(file, item).count(), 1);
    let pkg = a.symbol(MOD, "as pkg", "pkg");
    let directory = a.analysis.definition(pkg);
    assert_eq!(a.analysis.symbol(directory).role, Role::Directory);
    assert_eq!(a.at(MOD, "import lib", "lib"), (directory, Access::Read));
    assert_eq!(a.at(RELAY, "from lib", "lib"), (directory, Access::Read));
    assert_eq!(a.at(MOD, "pkg.item", "pkg"), (pkg, Access::Read));
}

#[test]
fn directory_paths_go_to_the_directory_without_hiding_local_declarations() {
    let a = clean(&[
        (MOD, "import lib\nimport lib/tools\nx = lib.one + tools.two"),
        ("/proj/lib/api.gcsl", "one = 1"),
        ("/proj/lib/tools/package.gcsl", "two = 2"),
    ]);
    let binding = a.symbol(MOD, "lib.one", "lib");
    assert_eq!(
        a.at(MOD, "import lib", "lib"),
        (binding, Access::Declaration)
    );
    let tools = a.symbol(MOD, "tools.two", "tools");
    let directory = a.analysis.definition(tools);
    assert_eq!(
        a.at(MOD, "lib/tools", "lib/tools"),
        (directory, Access::Read)
    );
    assert_eq!(a.declared(directory), ["/proj/lib/tools/package.gcsl:1:1"]);
}

#[test]
fn an_import_of_a_missing_name_has_no_source_occurrence() {
    let a = module_with(
        &[
            (MOD, "import absent as value from lib\nresult = value"),
            ("/proj/lib/api.gcsl", "let absent = 2"),
        ],
        &Sequential,
    );
    assert!(!a.analysis.diagnostics.is_empty());
    let at = a.find(MOD, "import absent", "absent");
    assert!(
        a.analysis
            .occurrence_at(at.file, at.range.start())
            .is_none()
    );
    let directory = a.symbol(MOD, "from lib", "lib");
    assert_eq!(a.analysis.symbol(directory).role, Role::Directory);
}

#[test]
fn imports_and_exports_across_directories() {
    let a = clean(&[
        ("/proj/mod.gcsl", "base = 1"),
        (
            "/proj/lib/maths.gcsl",
            "# Twice `x`.\nfn double(x: Int): Int { x * 2 }\ntype Rect = { w: Int }",
        ),
        ("/proj/again/all.gcsl", "export double from lib"),
        (
            "/proj/app/main.gcsl",
            "import lib\nimport double from lib\nimport again\nvalue = lib.double(1) + double(2) + again.double(3)\nfn r(x: lib.Rect): Int { x.w }",
        ),
    ]);
    const MAIN: &str = "/proj/app/main.gcsl";
    let double = a.symbol("/proj/lib/maths.gcsl", "fn double", "double");
    assert_eq!(
        a.analysis.symbol(double).documentation.as_deref(),
        Some("Twice `x`.")
    );
    let lib = a.symbol(MAIN, "import lib", "lib");
    assert_eq!(a.analysis.symbol(lib).role, Role::ImportedModule);
    assert_eq!(a.at(MAIN, "lib.double", "lib"), (lib, Access::Read));
    assert_eq!(a.at(MAIN, "lib.double", "double"), (double, Access::Call));
    // A name an import binds is declared at the import, and stands for
    // what it imports: go to declaration and go to definition differ.
    let imported = a.symbol(MAIN, "import double", "double");
    assert_eq!(a.analysis.symbol(imported).role, Role::ImportedName);
    assert_eq!(
        a.at(MAIN, "+ double(2)", "double"),
        (imported, Access::Call)
    );
    assert_eq!(a.analysis.definition(imported), double);
    // Through a directory that exports it, it is read as what it is.
    assert_eq!(a.at(MAIN, "again.double", "double"), (double, Access::Call));
    let exported = a.symbol("/proj/again/all.gcsl", "export double", "double");
    assert_eq!(a.analysis.symbol(exported).role, Role::ImportedName);
    assert_eq!(a.analysis.definition(exported), double, "{}", a.dump());
    // A type read through an imported directory.
    let rect = a.symbol("/proj/lib/maths.gcsl", "type Rect", "Rect");
    assert_eq!(a.at(MAIN, "lib.Rect", "Rect"), (rect, Access::Read));
    assert_eq!(
        a.analysis.type_definition(a.symbol(MAIN, "r(x", "x")),
        Some(rect)
    );
    let w = a.symbol("/proj/lib/maths.gcsl", "{ w: Int }", "w");
    assert_eq!(a.at(MAIN, "x.w", "w"), (w, Access::Read));
}

#[test]
fn dotted_declarations_merge_into_one_symbol() {
    let a = clean(&[
        ("/proj/mod.gcsl", "dev.peios.installerd = \"hello\""),
        (
            "/proj/b.gcsl",
            "dev.peios.kernel = \"there\"\nfn dev.peios.greet(name: String): String { \"hi {name}\" }",
        ),
        (
            "/proj/c.gcsl",
            "x = [dev.peios.installerd, dev.peios.greet(\"x\")]",
        ),
    ]);
    let dev = a.symbol("/proj/c.gcsl", "[dev", "dev");
    assert_eq!(
        a.declared(dev),
        ["/proj/mod.gcsl:1:1", "/proj/b.gcsl:1:1", "/proj/b.gcsl:2:4"]
    );
    assert_eq!(a.symbol(MOD, "dev.peios", "dev"), dev);
    assert_eq!(
        a.at("/proj/b.gcsl", "fn dev", "dev"),
        (dev, Access::Declaration)
    );
    let greet = a.symbol("/proj/b.gcsl", "peios.greet(name", "greet");
    let symbol = a.analysis.symbol(greet);
    assert_eq!(
        (&*symbol.name, symbol.role),
        ("dev.peios.greet", Role::Function)
    );
}

#[test]
fn each_name_of_a_dotted_declaration_is_a_symbol() {
    let a = clean(&[
        ("/proj/mod.gcsl", "dev.peios.installerd = \"hello\""),
        (
            "/proj/b.gcsl",
            "dev.peios.kernel = \"there\"
fn dev.peios.greet(name: String): String { \"hi {name}\" }
type dev.peios.Version = { major: Int }",
        ),
        (
            "/proj/c.gcsl",
            "x = [dev.peios.installerd, dev.peios.greet(\"x\")]
v: dev.peios.Version = { major = 1 }
fn major(w: dev.peios.Version): Int { w.major }",
        ),
    ]);
    const B: &str = "/proj/b.gcsl";
    const C: &str = "/proj/c.gcsl";
    // A middle name is one field wherever it is written, declared where
    // the first part writes it.
    let (peios, access) = a.at(MOD, "dev.peios", "peios");
    assert_eq!(access, Access::Declaration);
    let symbol = a.analysis.symbol(peios);
    assert_eq!((&*symbol.name, symbol.role), ("dev.peios", Role::Field));
    assert_eq!(
        a.declared(peios),
        [
            "/proj/mod.gcsl:1:5",
            "/proj/b.gcsl:1:5",
            "/proj/b.gcsl:2:8",
            "/proj/b.gcsl:3:10"
        ]
    );
    assert_eq!(
        a.at(B, "fn dev.peios", "peios"),
        (peios, Access::Declaration)
    );
    // A last name: a field, or the definition or type the part declares.
    let (installerd, access) = a.at(MOD, "peios.installerd", "installerd");
    assert_eq!(access, Access::Declaration);
    let symbol = a.analysis.symbol(installerd);
    assert_eq!(
        (&*symbol.name, symbol.role),
        ("dev.peios.installerd", Role::Field)
    );
    assert_eq!(symbol.ty.as_ref().map(|ty| &*ty.full), Some("\"hello\""));
    let greet = a.symbol(B, "peios.greet(name", "greet");
    assert_eq!(a.analysis.symbol(greet).role, Role::Function);
    let version = a.symbol(B, "type dev.peios.Version", "Version");
    assert_eq!(a.analysis.symbol(version).role, Role::Type);
    // Read through the object, by each name.
    assert_eq!(a.at(C, "[dev.peios", "peios"), (peios, Access::Read));
    assert_eq!(
        a.at(C, "peios.installerd,", "installerd"),
        (installerd, Access::Read)
    );
    assert_eq!(a.at(C, "dev.peios.greet(", "greet"), (greet, Access::Call));
    // A dotted type path.
    let dev = a.symbol(MOD, "dev.peios", "dev");
    assert_eq!(a.at(C, "v: dev", "dev"), (dev, Access::Read));
    assert_eq!(a.at(C, "v: dev.peios", "peios"), (peios, Access::Read));
    assert_eq!(
        a.at(C, "v: dev.peios.Version", "Version"),
        (version, Access::Read)
    );
    // In a definition checked alone, which does not make the object, only
    // the type's own name is known.
    assert_eq!(
        a.at(C, "w: dev.peios.Version", "Version"),
        (version, Access::Read)
    );
}

#[test]
fn a_long_quoted_type_keeps_only_the_dotted_fields_that_exist() {
    let path = format!("a.other.{}Leaf", "slot.".repeat(4096));
    let a = one(&format!(
        "a.other = 1\ntype `{path}` = distinct String\nz: {path} = {path}{{ \"ok\" }}\n"
    ));
    assert_eq!(a.goes_to(MOD, "z: a.other", "a"), ["/proj/mod.gcsl:1:1"]);
    assert_eq!(
        a.goes_to(MOD, "z: a.other", "other"),
        ["/proj/mod.gcsl:1:3"]
    );
    assert!(a.goes_to(MOD, "z: a.other.slot", "slot").is_empty());
    assert_eq!(a.goes_to(MOD, "Leaf = a", "Leaf"), ["/proj/mod.gcsl:2:6"]);
    assert_eq!(a.goes_to(MOD, "Leaf{", "Leaf"), ["/proj/mod.gcsl:2:6"]);
}

#[test]
fn lambdas_patterns_and_catch_arms() {
    let a = one("fn f(xs: List<Int>): Int {
    let [head, ...rest] = xs
    let { kind } = { kind = \"git\" }
    let add = (n) => n + head
    let got = try xs[5] catch err { Error::IndexOutOfRange => err.index }
    let sum = for item in rest { item }
    add(1) + got + sum[0] + (if kind == \"git\" { 1 } else { 0 })
}
");
    for (context, name) in [
        ("[head", "head"),
        ("...rest", "rest"),
        ("{ kind }", "kind"),
        ("let add", "add"),
        ("catch err", "err"),
        ("for item", "item"),
    ] {
        let (symbol, access) = a.at(MOD, context, name);
        assert_eq!(access, Access::Declaration, "`{name}`");
        assert_eq!(a.analysis.symbol(symbol).role, Role::Local, "`{name}`");
    }
    let head = a.symbol(MOD, "[head", "head");
    assert_eq!(a.at(MOD, "n + head", "head"), (head, Access::Read));
    let n = a.symbol(MOD, "(n)", "n");
    assert_eq!(a.analysis.symbol(n).role, Role::Parameter);
    assert_eq!(a.at(MOD, "=> n +", "n"), (n, Access::Read));
    let err = a.symbol(MOD, "catch err", "err");
    assert_eq!(a.at(MOD, "=> err.index", "err"), (err, Access::Read));
    assert_eq!(a.ty(MOD, "=> err.index", "err"), "Error::IndexOutOfRange");
    let member = a
        .analysis
        .symbol(a.symbol(MOD, "Error::IndexOutOfRange", "IndexOutOfRange"));
    assert_eq!(member.role, Role::EnumMember);
    assert_eq!(
        a.symbol(MOD, "add(1)", "add"),
        a.symbol(MOD, "let add", "add")
    );
    let hints = a.hints(MOD);
    for expected in [
        "2:14 Binding Int",
        "2:23 Binding List<Int>",
        "3:15 Binding \"git\"",
        "4:17 Parameter Int",
        "4:18 Result Int",
        "5:34 Binding Error::IndexOutOfRange",
        "6:23 Binding Int",
    ] {
        assert!(
            hints.iter().any(|hint| hint == expected),
            "{expected} in {hints:#?}"
        );
    }
}

#[test]
fn a_circular_parameter_bound_leaves_other_definitions_available() {
    for source in [
        "fn bad<T: T>(x: T): Int { x }\nbase = 1\ncopy = base",
        "fn bad<T: U, U: T>(x: T) { x.missing }\nbase = 1\ncopy = base",
        "type Bad<T: Id<T>> = { item: T }\ntype Id<U> = U\nbase = 1\ncopy = base",
    ] {
        let a = module_with(&[(MOD, source)], &Sequential);
        let message = render(&a.analysis.diagnostics, &a.sources, Color::Never);
        assert!(message.contains("refers back to itself"), "{message}");
        let base = a.symbol(MOD, "base = 1", "base");
        assert_eq!(a.at(MOD, "copy = base", "base"), (base, Access::Read));
    }
}

#[test]
fn a_private_name_hiding_a_field_does_not_make_a_method_read_it() {
    one("x = 1
let x = 2
fn show(xs: List<Int>) -> {} { xs.each(n => print(n)) }
y = x");
    one("x = 1
let x = 2
fn pair() { [this.x, x] }");
}

#[test]
fn bytes_completions_do_not_report_errors_in_the_prelude() {
    one("fn size(x: Bytes) { x.len() }\nfn encode(x: Bytes) { x.base64(urlSafe = true) }");
}

#[test]
fn a_missing_impl_is_inserted_after_the_member_in_its_own_file() {
    let declaration = "type E = enum trait { fn f(): Int }\ntype E::A = {}";
    let source = format!("{declaration}\nx = 1\n");
    let a = module_with(&[(MOD, &source)], &Sequential);
    let [diagnostic] = a.analysis.diagnostics.as_slice() else {
        panic!("{:?}", a.analysis.diagnostics)
    };
    let edit = &diagnostic.suggestions[0].edits[0];
    assert!(edit.replacement.contains("impl E for E::A"));
    assert_eq!(edit.span.file, a.file(MOD));
    assert_eq!(edit.span.range, TextRange::empty(TextSize::of(declaration)));
}

#[test]
fn suggestions_see_prelude_files_that_are_only_loaded_for_tools() {
    for (source, replacement) in [
        ("print1", "print"),
        ("eprnt", "eprint"),
        ("debg", "debug"),
        ("print-1", "print - 1"),
        ("let point = 1\npoint-1", "point - 1"),
    ] {
        let a = module_with(&[(MOD, source)], &Sequential);
        let problem = &a.analysis.diagnostics[0];
        assert_eq!(problem.suggestions[0].edits[0].replacement, replacement);
    }
}

#[test]
fn a_broken_alias_does_not_conflict_with_every_impl() {
    for target in ["Missing", "distinct ,"] {
        let source = format!(
            "type Version = {target}\nimpl Comparable for Version {{ fn compare(_other: Version): Int {{ 0 }} }}\n1"
        );
        let a = module_with(&[(MOD, &source)], &Sequential);
        let shown = render(&a.analysis.diagnostics, &a.sources, Color::Never);
        assert!(shown.contains("there is no type"), "{shown}");
        assert!(!shown.contains("two `impl`s"), "{shown}");
    }
    // Still compare valid receivers on either side of a broken one.
    let a = module_with(
        &[(
            MOD,
            "type Bad = Missing
        type Show = trait { fn show(): Int }
        impl Show for Int { fn show(): Int { 1 } }
        impl Show for Bad { fn show(): Int { 2 } }
        impl Show for Int { fn show(): Int { 3 } }
        1",
        )],
        &Sequential,
    );
    let shown = render(&a.analysis.diagnostics, &a.sources, Color::Never);
    assert_eq!(shown.matches("two `impl`s").count(), 1, "{shown}");
}

#[test]
fn checking_in_place_keeps_diagnostics_and_uses_after_a_unit_capture() {
    let source = "base = 1\nfn f() { let x = base\nx + tail() + missing }\nfn tail() { 1 }";
    let a = module_with(&[(MOD, source)], &Sequential);
    let [problem] = &a.analysis.diagnostics[..] else {
        panic!("{:#?}", a.analysis.diagnostics)
    };
    assert_eq!(problem.primary.span, a.find(MOD, "missing", "missing"));
    assert_eq!(
        a.symbol(MOD, "x + tail()", "tail"),
        a.symbol(MOD, "fn tail()", "tail")
    );
}

#[test]
fn diagnostics_are_those_checking_gives() {
    let files = [
        (
            "/proj/mod.gcsl",
            "x = 1\ny = x + \"no\"\nfn f(): Int { missing }",
        ),
        ("/proj/lib/a.gcsl", "z = undefined"),
    ];
    let a = module_with(&files, &Sequential);
    assert!(
        a.analysis.diagnostics.len() >= 3,
        "{:#?}",
        a.analysis.diagnostics
    );
    // What is right is analyzed all the same.
    let x = a.symbol(MOD, "x = 1", "x");
    assert_eq!(a.at(MOD, "y = x", "x"), (x, Access::Read));
}

/// Directories whose objects would hold themselves, through what they
/// export by name, are reported, as checking reports them.
#[test]
fn a_directory_whose_object_would_hold_itself() {
    let modules: [&[(&str, &str)]; 3] = [
        &[
            (MOD, ""),
            ("/proj/lib/deep/a.gcsl", "export lib/deep\nx = 1"),
            (
                "/proj/lib/a.gcsl",
                "import lib/deep\ny = deep.deep.deep\nz = deep.x",
            ),
        ],
        &[
            (MOD, "import libs/a\nz = a.b.y"),
            ("/proj/libs/a/a.gcsl", "export libs/b\nx = 1"),
            ("/proj/libs/b/a.gcsl", "export libs/a\ny = 2"),
        ],
        &[
            (MOD, "import lib\nz = lib"),
            ("/proj/lib/a.gcsl", "export lib/deep\nx = 1"),
            ("/proj/lib/deep/a.gcsl", "export lib\ny = 2"),
        ],
    ];
    for files in modules {
        let a = module_with(files, &Sequential);
        let shown = render(&a.analysis.diagnostics, &a.sources, Color::Never);
        assert!(
            shown.contains("is used as a value while its object is being made"),
            "{shown}"
        );
    }
    // What is right is analyzed all the same.
    let a = module_with(modules[0], &Sequential);
    let x = a.symbol("/proj/lib/deep/a.gcsl", "x = 1", "x");
    assert_eq!(a.at("/proj/lib/a.gcsl", "deep.x", "x"), (x, Access::Read));
}

/// A wrong definition has the type and the signature it would have if it
/// were answered alone, where the program checks it in place: one that
/// reads a value of its own directory, which has no answer, those in
/// cycles through a directory's object, which the engine finds and none of
/// which has an answer, and one a value of its directory needs, through
/// the directory's object. The same on many threads.
#[test]
fn a_wrong_definition_checked_in_place_has_its_type() {
    let modules: [(&[(&str, &str)], &str); 4] = [
        (
            &[(
                MOD,
                "v = 1\nfn f(): Int { v + \"s\" }\nfn g() { v + \"s\" }\nfn h() { 1 + \"s\" }",
            )],
            MOD,
        ),
        (
            &[
                (MOD, ""),
                ("/proj/lib/a.gcsl", "export lib/deep"),
                (
                    "/proj/lib/deep/a.gcsl",
                    "import lib\nfn f(): Int { lib.deep.f() }",
                ),
            ],
            "/proj/lib/deep/a.gcsl",
        ),
        (
            &[
                (MOD, ""),
                (
                    "/proj/lib/deep/a.gcsl",
                    "export lib/deep\nfn f(): Int { deep.deep.f() }",
                ),
            ],
            "/proj/lib/deep/a.gcsl",
        ),
        (
            &[
                (MOD, ""),
                (
                    "/proj/lib/a.gcsl",
                    "import lib\nfn f(): Int { lib.v + 1 }\nv = f()",
                ),
            ],
            "/proj/lib/a.gcsl",
        ),
    ];
    let threads = Threads(AtomicUsize::new(0));
    for (files, path) in modules {
        let a = module_with(files, &Sequential);
        assert!(!a.analysis.diagnostics.is_empty(), "`f` is wrong");
        let f = a.analysis.symbol(a.symbol(path, "fn f", "f"));
        assert_eq!(
            f.ty.as_ref().map(|ty| &*ty.full),
            Some("(): Int"),
            "{}",
            a.dump()
        );
        assert!(f.signature.is_some());
        assert_eq!(
            format!("{:?}", module_with(files, &threads).analysis),
            format!("{:?}", a.analysis)
        );
    }
    // One whose result is not written has the type one answered has.
    let a = module_with(modules[0].0, &Sequential);
    let ty = |name: &str| {
        let symbol = a
            .analysis
            .symbol(a.symbol(MOD, &format!("fn {name}"), name));
        symbol.ty.as_ref().map(|ty| ty.full.to_string())
    };
    assert_eq!(ty("g"), ty("h"));
    assert_eq!(ty("h").as_deref(), Some("(): {error}"));
}

#[test]
fn a_file_is_analyzed_as_it_is_checked() {
    let files = [
        ("/proj/mod.gcsl", "base = 1"),
        ("/proj/run/go.gcsls", "import lib\nlet n = lib.k + 1\nn"),
        ("/proj/lib/a.gcsl", "k = 2\nbad = 1 + \"x\""),
    ];
    let mut sources = SourceMap::new();
    let analysis = analyze_file(
        &mut sources,
        Arc::new(host(&files)),
        &Options::new(),
        &Sequential,
        "/proj/run/go.gcsls".as_ref(),
    )
    .expect("a file");
    let checked = check_file(
        &mut SourceMap::new(),
        Arc::new(host(&files)),
        &Options::new(),
        &Sequential,
        "/proj/run/go.gcsls".as_ref(),
    )
    .expect("a file");
    assert_eq!(analysis.diagnostics, checked.diagnostics);
    assert!(!analysis.diagnostics.is_empty());
    let a = Analyzed { analysis, sources };
    let k = a.symbol("/proj/lib/a.gcsl", "k = 2", "k");
    assert_eq!(a.at("/proj/run/go.gcsls", "lib.k", "k"), (k, Access::Read));
    assert_eq!(a.hints("/proj/run/go.gcsls"), ["2:6 Binding Int"]);
}

#[test]
fn a_method_called_through_a_value_that_may_be_none_is_called() {
    let a = one("type Square = { side: Int }
impl Square { fn grow(by: Int): Square { { side = this.side + by } } }
let s: Square? = { side = 1 }
x = s?.grow(1)
");
    let grow = a.symbol(MOD, "fn grow", "grow");
    assert_eq!(a.at(MOD, "s?.grow", "grow"), (grow, Access::Call));
    assert!(a.analysis.calls(a.file(MOD))[0].symbol == Some(grow));
}

#[test]
fn a_name_assigned_has_the_type_it_has_after() {
    let a = one("fn plain(): Int {
    let mut subtotal = 0
    subtotal := subtotal + 1
    subtotal
}
fn compound(): Int {
    let mut total = 0
    total += 2
    total
}
fn changes(): String {
    let mut state = 1
    let next = state + 1
    state := \"ready\"
    \"{state} {next}\"
}
fn pinned(): List<Int | String> {
    let mut either: Int | String = 1
    let first = either
    either := 2
    [first, either]
}
");
    for (context, name, ty) in [
        ("subtotal := subtotal", "subtotal", "Int"),
        ("total += 2", "total", "Int"),
        ("state := \"ready\"", "state", "\"ready\""),
        // With a written type, what it is known to hold after.
        ("either := 2", "either", "2"),
    ] {
        assert_eq!(a.at(MOD, context, name).1, Access::Write, "`{context}`");
        assert_eq!(a.ty(MOD, context, name), ty, "`{context}`");
    }
}

#[test]
fn a_member_declared_names_its_enum() {
    let a = one("type Shape = enum\ntype Shape::Square = { side: Int }\n");
    let shape = a.symbol(MOD, "type Shape =", "Shape");
    assert_eq!(
        a.at(MOD, "type Shape::Square", "Shape"),
        (shape, Access::Read)
    );
}

#[test]
fn this_is_a_parameter_of_its_definition() {
    let a = one("type Square = { side: Int }
impl Square {
    fn area(): Int { this.side * this.side }
    fn grow(): Square { { side = this.side + 1 } }
}
");
    let this = a.symbol(MOD, "{ this.side * this", "this");
    let symbol = a.analysis.symbol(this);
    assert_eq!((&*symbol.name, symbol.role), ("this", Role::Parameter));
    assert_eq!(symbol.ty.as_ref().map(|ty| &*ty.full), Some("This"));
    // Declared at its definition's name, with the type it is called on.
    assert_eq!(a.declared(this), ["/proj/mod.gcsl:3:8"]);
    let square = a.symbol(MOD, "type Square", "Square");
    assert_eq!(a.analysis.type_definition(this), Some(square));
    assert_eq!(a.at(MOD, "* this.side", "this"), (this, Access::Read));
    // Each definition's is its own.
    assert_ne!(a.symbol(MOD, "{ side = this", "this"), this);
}

#[test]
fn an_imported_directory_is_a_symbol() {
    let a = clean(&[
        ("/proj/mod.gcsl", "base = 1"),
        ("/proj/lib/b.gcsl", "fn two(): Int { 2 }"),
        ("/proj/lib/a.gcsl", "fn one(): Int { 1 }"),
        ("/proj/pk/a.gcsl", "fn three(): Int { 3 }"),
        ("/proj/pk/mod.gcsl", "fn four(): Int { 4 }"),
        (
            "/proj/app/main.gcsl",
            "import lib\nimport pk\nx = lib.one() + pk.four()",
        ),
    ]);
    const MAIN: &str = "/proj/app/main.gcsl";
    let lib = a.symbol(MAIN, "import lib", "lib");
    assert_eq!(a.analysis.symbol(lib).role, Role::ImportedModule);
    // Go to definition: the directory, declared at its first file's start.
    let directory = a.analysis.definition(lib);
    assert_ne!(directory, lib);
    let symbol = a.analysis.symbol(directory);
    assert_eq!((&*symbol.name, symbol.role), ("lib", Role::Directory));
    assert_eq!(a.declared(directory), ["/proj/lib/a.gcsl:1:1"]);
    // A module's top, as a module inside another's is, is declared at its
    // marker file.
    let top = a.analysis.definition(a.symbol(MAIN, "import pk", "pk"));
    assert_eq!(a.analysis.symbol(top).role, Role::Directory);
    assert_eq!(a.declared(top), ["/proj/pk/mod.gcsl:1:1"]);
}

/// The cursor in a test's text, which [`help_in`] takes out.
const CURSOR: char = '‸';

#[test]
fn a_static_value_read_goes_to_its_declaration_with_its_type() {
    let a = one(
        "type Scale = distinct Int\nimpl Scale {\n    # A fixed multiplier.\n    static factor = 3\n}\nvalue = Scale.factor",
    );
    let declared = a.symbol(MOD, "static factor", "factor");
    assert_eq!(
        a.at(MOD, "Scale.factor", "factor"),
        (declared, Access::Read)
    );
    assert_eq!(a.ty(MOD, "Scale.factor", "factor"), "3");
    assert_eq!(
        a.analysis.symbol(declared).documentation.as_deref(),
        Some("A fixed multiplier.")
    );
}

#[test]
fn signature_help_selects_the_first_parameter_even_with_a_default() {
    for call in ["f(‸)", "f(‸1)"] {
        let text = format!(
            "fn f(first: Int = 2, later: Int = 3): Int {{ first + later }}\nvalue = {call}"
        );
        let help = help_in(&[(MOD, &text)], MOD).expect("a call at the cursor");
        assert!(help.contains("[first: Int = 2]"), "{help}");
    }
}

/// Signature help at the cursor in the file at `path` of `files`, the
/// module at `/proj`, which may be wrong: what is called, as written, and
/// its signature, with the parameter the argument at the cursor fills, or
/// that one written there would, in brackets; then the signature with the
/// call's own types, if it has one; then each argument, with the
/// parameters it fills. `None` if no call holds the cursor.
fn help_in(files: &[(&str, &str)], path: &str) -> Option<String> {
    let mut at = None;
    let mut taken = Vec::new();
    for (file, text) in files {
        if *file == path {
            at = text.find(CURSOR);
        }
        taken.push((*file, text.replacen(CURSOR, "", 1)));
    }
    let at = TextSize::try_from(at.expect("a cursor")).unwrap();
    let files: Vec<(&str, &str)> = taken.iter().map(|(file, text)| (*file, &**text)).collect();
    let a = module_with(&files, &Sequential);
    let file = a.file(path);
    let text = a.sources.file(file).text();
    let found = a.analysis.call_at(file, at)?;
    let call = found.call;
    let name = |index: &usize| call.signature.params[*index].name.as_deref().unwrap_or("_");
    let shown = |signature: &Signature| -> String {
        let params: Vec<String> = signature
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                let rest = if param.rest { "..." } else { "" };
                let name = param.name.as_deref().unwrap_or("_");
                let mut shown = format!("{rest}{name}: {}", param.ty.full);
                match &param.default {
                    Some(default) => shown += &format!(" = {default}"),
                    None if param.has_default => shown += " = …",
                    None => {}
                }
                if Some(index) == found.parameter {
                    shown = format!("[{shown}]");
                }
                shown
            })
            .collect();
        let type_params = match &signature.type_params[..] {
            [] => String::new(),
            names => format!("<{}>", names.join(", ")),
        };
        format!(
            "{type_params}({}): {}",
            params.join(", "),
            signature.result.full
        )
    };
    let mut out = format!("{}{}", &text[call.callee.range], shown(&call.signature));
    if let Some(instantiated) = &call.instantiated {
        out += &format!(" as {}", shown(instantiated));
    }
    for argument in &call.arguments {
        let names: Vec<&str> = argument.parameters.iter().map(name).collect();
        let names = if names.is_empty() {
            "-".to_owned()
        } else {
            names.join(", ")
        };
        out += &format!("; {} -> {names}", text[argument.span.range].trim());
    }
    if let Some(argument) = found.argument {
        out += &format!("; at {argument}");
    }
    Some(out)
}

/// Signature help at the cursor in a module of one file of `text`.
fn help(text: &str) -> Option<String> {
    help_in(&[(MOD, text)], MOD)
}

#[test]
fn signature_help_for_each_kind_of_callable() {
    let square = "type Square = { side: Int }
impl Square {
    fn grow(by: Int): Square { { side = this.side + by } }
    static fn of(n: Int): Square { { side = n } }
}
let s: Square = { side = 1 }
";
    // A function, a method, a `static fn`, and a type's attached function.
    assert_eq!(
        help("fn f(a: Int, b: String): Int { a }\nx = f(1, ‸\"b\")").as_deref(),
        Some("f(a: Int, [b: String]): Int; 1 -> a; \"b\" -> b; at 1")
    );
    assert_eq!(
        help(&format!("{square}x = s.grow(‸1)")).as_deref(),
        Some("grow([by: Int]): Square; 1 -> by; at 0")
    );
    assert_eq!(
        help(&format!("{square}x = Square.of(‸2)")).as_deref(),
        Some("of([n: Int]): Square; 2 -> n; at 0")
    );
    assert_eq!(
        help(
            "type Version = distinct String
fn Version(text: String): Version { Version{ text } }
v = Version(‸\"1\")"
        )
        .as_deref(),
        Some("Version([text: String]): Version; \"1\" -> text; at 0")
    );
    // A lambda held in a binding, and one checked at each call, whose
    // parameters each call gives types.
    assert_eq!(
        help("let add = (n: Int) => n + 1\nx = add(‸2)").as_deref(),
        Some("add([n: Int]): Int; 2 -> n; at 0")
    );
    assert_eq!(
        help("let add = (a, b) => a + b\nx = add(1, ‸2)").as_deref(),
        Some("add(a: , [b: ]):  as (a: Int, [b: Int]): Int; 1 -> a; 2 -> b; at 1")
    );
    // Imported from another directory, by name and through the directory.
    // A parameter's default is the declaration's.
    let lib = (
        "/proj/lib/maths.gcsl",
        "fn double(x: Int, by: Int = 2): Int { x * by }",
    );
    const MAIN: &str = "/proj/app/main.gcsl";
    assert_eq!(
        help_in(
            &[
                (MOD, "base = 1"),
                lib,
                (MAIN, "import double from lib\nvalue = double(‸2)")
            ],
            MAIN
        )
        .as_deref(),
        Some("double([x: Int], by: Int = 2): Int; 2 -> x; at 0")
    );
    assert_eq!(
        help_in(
            &[
                (MOD, "base = 1"),
                lib,
                (MAIN, "import lib\nvalue = lib.double(1, ‸by = 3)")
            ],
            MAIN
        )
        .as_deref(),
        Some("double(x: Int, [by: Int = 2]): Int; 1 -> x; by = 3 -> by; at 1")
    );
    // What is called is the symbol named there.
    let a = one(&format!("{square}x = s.grow(1)"));
    let call = &a.analysis.calls(a.file(MOD))[0];
    assert_eq!(call.symbol, Some(a.symbol(MOD, "fn grow", "grow")));
}

#[test]
fn signature_help_maps_each_kind_of_argument() {
    let g = "fn g(a: Int, b: Int = 2, ...rest: Int): Int { a }\n";
    // By name; with a default, which is only given by name; to the rest.
    assert_eq!(
        help(&format!("{g}x = g(1, b = ‸3)")).as_deref(),
        Some("g(a: Int, [b: Int = 2], ...rest: Int): Int; 1 -> a; b = 3 -> b; at 1")
    );
    assert_eq!(
        help(&format!("{g}x = g(1, 5, ‸6)")).as_deref(),
        Some("g(a: Int, b: Int = 2, [...rest: Int]): Int; 1 -> a; 5 -> rest; 6 -> rest; at 2")
    );
    // Between arguments: what one written there would fill.
    assert_eq!(
        help("fn f(a: Int, b: String): Int { a }\nx = f(1,‸ \"b\")").as_deref(),
        Some("f(a: Int, [b: String]): Int; 1 -> a; \"b\" -> b")
    );
    // A spread list: of unknown length, to the rest; of known length, one
    // parameter for each item.
    assert_eq!(
        help(&format!("{g}let xs: List<Int> = [1]\nx = g(1, ...xs‸)")).as_deref(),
        Some("g(a: Int, b: Int = 2, [...rest: Int]): Int; 1 -> a; ...xs -> rest; at 1")
    );
    assert_eq!(
        help("fn h(a: Int, c: Int): Int { a }\nx = h(...[1, 2]‸)").as_deref(),
        Some("h([a: Int], c: Int): Int; ...[1, 2] -> a, c; at 0")
    );
    assert_eq!(
        help("fn h(a: Int, b: Int, c: Int): Int { a }\nx = h(...[1, 2], ‸").as_deref(),
        Some("h(a: Int, b: Int, [c: Int]): Int; ...[1, 2] -> a, b")
    );
    assert_eq!(
        help(&format!("{g}x = g(1, 2, 3, ‸")).as_deref(),
        Some("g(a: Int, b: Int = 2, [...rest: Int]): Int; 1 -> a; 2 -> rest; 3 -> rest")
    );
    // The block after the arguments fills the last positional parameter,
    // in it and in the parentheses alike.
    let run = "fn run(times: Int, body: (): Int): Int { body() }\n";
    assert_eq!(
        help(&format!("{run}x = run(3) {{ ‸1 }}")).as_deref(),
        Some("run(times: Int, [body: (): Int]): Int; 3 -> times; { 1 } -> body; at 1")
    );
    assert_eq!(
        help(&format!("{run}x = run(‸3) {{ 1 }}")).as_deref(),
        Some("run([times: Int], body: (): Int): Int; 3 -> times; { 1 } -> body; at 0")
    );
    assert_eq!(
        help(&format!("{run}x = run(3, ‸) {{ 1 }}")).as_deref(),
        Some("run(times: Int, body: (): Int): Int; 3 -> times; { 1 } -> body")
    );
    // The innermost call holds the cursor.
    assert_eq!(
        help("fn f(a: Int, b: String): Int { a }\nx = f(f(‸1, \"a\"), \"b\")").as_deref(),
        Some("f([a: Int], b: String): Int; 1 -> a; \"a\" -> b; at 0")
    );
}

#[test]
fn a_wide_call_keeps_the_first_named_parameter_and_the_other_valid_arguments() {
    let mut names = (0..40).map(|i| format!("p{i}")).collect::<Vec<_>>();
    names[39] = "p0".into();
    let parameters = names
        .iter()
        .map(|name| format!("{name}: Int"))
        .collect::<Vec<_>>();
    let arguments = names
        .iter()
        .rev()
        .map(|name| format!("{name} = 1"))
        .collect::<Vec<_>>();
    let text = format!(
        "fn f({}): Int {{ p0 }}\nx = f({})",
        parameters.join(", "),
        arguments.join(", ")
    );
    let analyzed = module_with(&[(MOD, &text)], &Sequential);
    let arguments = &analyzed.analysis.calls(analyzed.file(MOD))[0].arguments;
    assert_eq!(arguments.len(), 40);
    assert_eq!(arguments[0].parameters, [0]);
    for (i, argument) in arguments[1..39].iter().enumerate() {
        assert_eq!(argument.parameters, [38 - i]);
    }
    assert!(arguments[39].parameters.is_empty());
}

#[test]
fn arguments_that_are_wrong_fill_nothing() {
    let f = "fn f(a: Int, b: Int = 2, ...rest: Int): Int { a }\n";
    // Given twice; the rest by name; by position after a name; more than
    // a call without a rest parameter takes.
    assert_eq!(
        help(&format!("{f}x = f(a = 1, a = ‸2)")).as_deref(),
        Some("f(a: Int, b: Int = 2, ...rest: Int): Int; a = 1 -> a; a = 2 -> -; at 1")
    );
    assert_eq!(
        help(&format!("{f}x = f(1, rest = ‸2)")).as_deref(),
        Some("f(a: Int, b: Int = 2, ...rest: Int): Int; 1 -> a; rest = 2 -> -; at 1")
    );
    assert_eq!(
        help(&format!("{f}x = f(b = 1, ‸2)")).as_deref(),
        Some("f(a: Int, b: Int = 2, ...rest: Int): Int; b = 1 -> b; 2 -> -; at 1")
    );
    assert_eq!(
        help("fn h(a: Int): Int { a }\nx = h(1, ‸2)").as_deref(),
        Some("h(a: Int): Int; 1 -> a; 2 -> -; at 1")
    );
    // After an argument given by name, only another can follow.
    assert_eq!(
        help(&format!("{f}x = f(1, b = 2, ‸)")).as_deref(),
        Some("f(a: Int, b: Int = 2, ...rest: Int): Int; 1 -> a; b = 2 -> b")
    );
}

#[test]
fn signature_text_quotes_names_without_changing_argument_keys() {
    let a = one(
        "fn echo<`some type`>(`a value`: `some type`): `some type` { `a value` }
fn read(`get x`: () -> Int) -> Int { `get x`() }",
    );
    let echo = a
        .analysis
        .symbol(a.symbol(MOD, "fn echo", "echo"))
        .signature
        .as_ref()
        .unwrap();
    assert_eq!(&*echo.type_params[0], "`some type`");
    assert_eq!(echo.params[0].name.as_deref(), Some("a value"));
    let read = a
        .analysis
        .symbol(a.symbol(MOD, "fn read", "read"))
        .signature
        .as_ref()
        .unwrap();
    assert_eq!(&*read.throws.as_ref().unwrap().params[0], "`get x`");
}

#[test]
fn signature_help_for_generic_callables() {
    // As declared, and with the types this call gives.
    assert_eq!(
        help("fn first<T>(xs: List<T>): T { xs[0] }\nn = first(‸[1, 2])").as_deref(),
        Some("first<T>([xs: List<T>]): T as ([xs: List<1 | 2>]): 1 | 2; [1, 2] -> xs; at 0")
    );
    // A call that is wrong has its types worked out only as far as the
    // checker got.
    assert_eq!(
        help("fn first<T>(xs: List<T>): T { xs[0] }\nn = first(‸").as_deref(),
        Some("first<T>([xs: List<T>]): T")
    );
}

#[test]
fn signature_help_for_unfinished_calls() {
    let f = "fn f(a: Int, b: String): Int { a }\n";
    let g = "fn g(a: Int, b: Int = 2, ...rest: Int): Int { a }\n";
    let square = "type Square = { side: Int }
impl Square { fn grow(by: Int): Square { { side = this.side + by } } }
let s: Square = { side = 1 }
";
    // `f(1, `, at the end of the file: the next argument, by position.
    assert_eq!(
        help(&format!("{f}x = f(1, ‸")).as_deref(),
        Some("f(a: Int, [b: String]): Int; 1 -> a")
    );
    assert_eq!(
        help(&format!("{g}x = g(1, ‸")).as_deref(),
        Some("g(a: Int, b: Int = 2, [...rest: Int]): Int; 1 -> a")
    );
    // `f(a, b = `, with an argument that is not defined.
    assert_eq!(
        help(&format!("{g}x = g(a, b = ‸")).as_deref(),
        Some("g(a: Int, [b: Int = 2], ...rest: Int): Int; a -> a; b = -> b; at 1")
    );
    // `obj.method(` and `f(`.
    assert_eq!(
        help(&format!("{square}x = s.grow(‸")).as_deref(),
        Some("grow([by: Int]): Square")
    );
    assert_eq!(
        help(&format!("{f}x = f(‸")).as_deref(),
        Some("f([a: Int], b: String): Int")
    );
    // Not closed before the block around it is.
    assert_eq!(
        help(&format!("{f}fn k() {{ f(1, ‸\n}}")).as_deref(),
        Some("f(a: Int, [b: String]): Int; 1 -> a")
    );
    assert_eq!(
        help(&format!("{square}fn k() {{ s.grow(‸ }}")).as_deref(),
        Some("grow([by: Int]): Square")
    );
}

#[test]
fn no_signature_help_where_nothing_callable_is_called() {
    // Not callable; not defined; outside the parentheses.
    assert_eq!(help("x = 5\ny = x(‸1)"), None);
    assert_eq!(help("y = nope(‸1)"), None);
    assert_eq!(help("fn f(a: Int): Int { a }\nx = f‸(1)"), None);
    assert_eq!(help("fn f(a: Int): Int { a }\nx = f(1)‸"), None);
}

/// Jobs on four threads.
struct Threads(AtomicUsize);

impl Jobs for Threads {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        self.0.fetch_add(count, Ordering::Relaxed);
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        job(index);
                    }
                });
            }
        });
    }
}

/// A module of several directories, whose definitions use each other.
const SPREAD: &[(&str, &str)] = &[
    (
        "/proj/mod.gcsl",
        "type Version = { major: Int; minor: Int }",
    ),
    (
        "/proj/a/one.gcsl",
        "fn bump(v: Version): Version { { major = v.major; minor = v.minor + 1 } }\nfn twice(v: Version) { bump(bump(v)) }\nlet mut t = 0\nfor i in 0..3 { t += i }\ntotal = t",
    ),
    (
        "/proj/b/two.gcsl",
        "import a\nfn use(): Int { a.twice({ major = 1; minor = 0 }).minor }\nfn more(x: Int | String) { if x is Int { x * use() } else { 0 } }\nvalue = more(2) + a.total",
    ),
    (
        "/proj/c/three.gcsl",
        "import b\nimport bump from a\nfn last() { bump(b.value) }",
    ),
];

#[test]
fn analyses_on_many_threads_are_the_same_as_on_one() {
    // `three.gcsl` is wrong: `b.value` is not a `Version`.
    let expected = format!("{:?}", module_with(SPREAD, &Sequential).analysis);
    for _ in 0..10 {
        let threads = Threads(AtomicUsize::new(0));
        let (first, second) = thread::scope(|scope| {
            let analyze =
                || scope.spawn(|| format!("{:?}", module_with(SPREAD, &threads).analysis));
            let first = analyze();
            let second = analyze();
            (first.join().unwrap(), second.join().unwrap())
        });
        assert!(threads.0.load(Ordering::Relaxed) > 0, "jobs ran on threads");
        assert_eq!(first, expected);
        assert_eq!(second, expected);
    }
}

/// A top-level definition's `this` is its directory's object, of the
/// fields made before it, as in an object block, whether the definition
/// could be answered alone or not: `this.x` reads `x`, and one that does
/// not use `this` has no type for it, whether checked in place, as `g`,
/// which reads `v`, is, or answered, as `h` is.
#[test]
fn this_in_a_top_level_definition_is_its_directory_answered_or_not() {
    let a = clean(&[(
        MOD,
        "x = 1\nv = 2\nfn f(): Int { this.x }\nfn g(): Int { v }\nfn h(): Int { 1 }\ny = f() + g() + h()",
    )]);
    let this = |name: &str| {
        let at = a.find(MOD, &format!("fn {name}"), name);
        let (_, symbol) = a
            .analysis
            .symbols()
            .find(|(_, symbol)| &*symbol.name == "this" && symbol.declared == [at])
            .unwrap_or_else(|| panic!("no `this` of `{name}`"));
        symbol.ty.as_ref().map(|ty| ty.full.to_string())
    };
    assert_eq!(this("f").as_deref(), Some("{ x: Int; v: Int }"));
    assert_eq!(this("g"), None);
    assert_eq!(this("h"), None);
}

/// Definitions in two cycles that share a definition, across directories,
/// have the same analysis on many threads as on one. `f1` names `f2`,
/// which is `c.gcsl`'s as well as `lib/deep`'s, so the three use each
/// other, and are answered as one group. Before groups, the engine found
/// one cycle or the other, by where the jobs entered them, and gave those
/// in it no answer: on several threads `c.gcsl`'s `f2` was checked in
/// place, and its `this` had another type.
#[test]
fn definitions_in_cycles_that_share_one_are_the_same_on_many_threads() {
    let files: &[(&str, &str)] = &[
        (MOD, "fn f1(): Int { deep.f2() }"),
        ("/proj/b.gcsl", "export lib/deep"),
        ("/proj/c.gcsl", "fn f2(): Int { deep.f2() }"),
        ("/proj/lib/deep/a.gcsl", "fn f2(): Int { f1() }"),
    ];
    let expected = format!("{:?}", clean(files).analysis);
    let threads = Threads(AtomicUsize::new(0));
    for _ in 0..20 {
        assert_eq!(
            format!("{:?}", module_with(files, &threads).analysis),
            expected
        );
    }
    assert!(threads.0.load(Ordering::Relaxed) > 0, "jobs ran on threads");
}

#[test]
fn an_analysis_can_be_sent_and_shared() {
    fn shared<T: Send + Sync + 'static>(_: &T) {}
    shared(&module_with(SPREAD, &Sequential).analysis);
}

#[test]
fn hints_say_what_they_are_the_types_of() {
    let a = one("fn f(n: Int) { n + 1 }\nlet g = (m) => m * 2\nx = g(f(1))\n");
    let kinds: Vec<HintKind> = a
        .analysis
        .inlay_hints(a.file(MOD))
        .iter()
        .map(|hint| hint.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            HintKind::Result,
            HintKind::Binding,
            HintKind::Parameter,
            HintKind::Result,
            HintKind::Binding,
        ]
    );
}

#[test]
fn a_field_read_goes_to_where_the_field_was_written() {
    let a = one("let pkg = {
    # The package's name.
    name = \"zlib\"
    jobs = 4
}
shown = pkg.name
fn show(p: { name: String }) { p.name }
let typed: { jobs: Int } = pkg
j = typed.jobs
both = if pkg.jobs > 2 { { name = \"a\" } } else { { name = \"b\" } }
picked = both.name
other = { ...pkg; jobs = 8 }
o = \"{other.jobs}\" + other.name.toString()
s = show(pkg)
");
    assert_eq!(a.goes_to(MOD, "pkg.name", "name"), [format!("{MOD}:3:5")]);
    let (name, access) = a.at(MOD, "pkg.name", "name");
    assert_eq!(access, Access::Read);
    let symbol = a.analysis.symbol(name);
    assert_eq!(symbol.role, Role::Field);
    assert_eq!(symbol.documentation.as_deref(), Some("The package's name."));
    assert_eq!(symbol.ty.as_ref().map(|ty| &*ty.full), Some("\"zlib\""));
    // A value given a written type: the read goes to the type's field.
    assert_eq!(a.goes_to(MOD, "p.name", "name"), [format!("{MOD}:7:14")]);
    assert_eq!(a.at(MOD, "{ name: String }", "name").1, Access::Declaration);
    assert_eq!(
        a.goes_to(MOD, "typed.jobs", "jobs"),
        [format!("{MOD}:8:14")]
    );
    // Several places: one occurrence, and the others further.
    assert!(a.named(MOD, "both.name", "name"));
    assert_eq!(
        a.goes_to(MOD, "both.name", "name"),
        [format!("{MOD}:10:28"), format!("{MOD}:10:52")]
    );
    // Spreads.
    assert_eq!(
        a.goes_to(MOD, "other.jobs", "jobs"),
        [format!("{MOD}:12:19")]
    );
    assert_eq!(a.goes_to(MOD, "other.name", "name"), [format!("{MOD}:3:5")]);
    // A method is not a field.
    let len = a.find(MOD, "name.toString()", "toString");
    let method = a.analysis.occurrence_at(len.file, len.range.start());
    assert!(
        method.is_none_or(|method| a.analysis.symbol(method.symbol).role != Role::Field),
        "{}",
        a.dump()
    );
}

#[test]
fn field_locations_are_shared_only_within_one_declaration() {
    let a = one("type Pair<T> = { first: T; last: T }
type Other = { first: Bool }
fn both(x: Pair<Int>, y: Pair<String>, z: Other) {
    [x.first, y.first, x.last, z.first]
}
");
    for (read, ty) in [("x.first", "Int"), ("y.first", "String")] {
        assert_eq!(a.goes_to(MOD, read, "first"), [format!("{MOD}:1:18")]);
        assert_eq!(a.ty(MOD, read, read), ty);
    }
    assert_eq!(a.goes_to(MOD, "x.last", "last"), [format!("{MOD}:1:28")]);
    assert_eq!(a.goes_to(MOD, "z.first", "first"), [format!("{MOD}:2:16")]);
    assert_eq!(a.ty(MOD, "z.first", "z.first"), "Bool");
}

#[test]
fn fields_are_followed_through_types_generics_and_narrowing() {
    let a = one("type Package = { name: String; jobs: Int }
type Git = { kind: \"git\"; url: String }
type Tar = { kind: \"tar\"; url: String }
fn named(p: Package): String { p.name }
made = Package{ name = \"zlib\"; jobs = 1 }
fn either(s: Git | Tar): String { s.url }
fn ensure<T: { jobs: Int }>(pkg: T): T { if pkg.jobs > 0 { pkg } else { pkg } }
kept = ensure({ jobs = 2; extra = true })
e = kept.extra
fn narrowed(s: Git | Tar): String { if s.kind == \"git\" { s.url } else { \"\" } }
let maybe = if made.jobs > 0 { { size = 1 } } else { none }
m = if maybe != none { maybe.size } else { 0 }
box = { mut count = 1; count += 1; fn area() { 2 } }
c = box.count + box.area()
shape = { width = 2; fn double() { this.width * 2 } }
");
    // A named type: its declaration's field, as before.
    assert_eq!(a.goes_to(MOD, "p.name", "name"), [format!("{MOD}:1:18")]);
    // `Type{ … }`: each field is the type's field too.
    assert_eq!(
        a.goes_to(MOD, "Package{ name", "name"),
        [format!("{MOD}:5:17"), format!("{MOD}:1:18")]
    );
    // A union of written types, read where both have the field.
    assert_eq!(
        a.goes_to(MOD, "s.url }", "url"),
        [format!("{MOD}:2:27"), format!("{MOD}:3:27")]
    );
    // A type parameter's bound.
    assert_eq!(a.goes_to(MOD, "pkg.jobs", "jobs"), [format!("{MOD}:7:16")]);
    // What a generic function returns keeps what it was given.
    assert_eq!(
        a.goes_to(MOD, "kept.extra", "extra"),
        [format!("{MOD}:8:27")]
    );
    // Narrowing.
    assert_eq!(
        a.goes_to(MOD, "s.url } else", "url"),
        [format!("{MOD}:2:27")]
    );
    assert_eq!(
        a.goes_to(MOD, "maybe.size", "size"),
        [format!("{MOD}:11:34")]
    );
    // A `mut` field, and a definition in an object.
    assert_eq!(
        a.goes_to(MOD, "box.count", "count"),
        [format!("{MOD}:13:13")]
    );
    assert_eq!(a.goes_to(MOD, "box.area", "area"), [format!("{MOD}:13:39")]);
    // `this` in a definition in an object.
    assert_eq!(
        a.goes_to(MOD, "this.width", "width"),
        [format!("{MOD}:15:11")]
    );
}

#[test]
fn narrowing_keeps_every_field_origin_for_repeated_aliases() {
    let a = one(r#"type A<T> = { n: T }
type B<T> = { n: T }
type Input = A<Int> | B<Int> | A<Int> | A<String>
fn f(x: Input) { if x.n is Int { x.n + 1 } else { x.n + "!" } }
[f({ n = 1 }), f({ n = "hi" })]"#);
    assert_eq!(
        a.goes_to(MOD, "x.n + 1", "n"),
        [format!("{MOD}:1:15"), format!("{MOD}:2:15")]
    );
    assert_eq!(a.goes_to(MOD, r#"x.n + "!""#, "n"), [format!("{MOD}:1:15")]);
}

#[test]
fn fields_are_followed_across_definitions_and_directories() {
    let files: &[(&str, &str)] = &[
        (
            MOD,
            "fn make() { { name = \"zlib\"; jobs = 4 } }\nfn use(): String { make().name }\nlet { name; jobs } = make()\nshown = \"{name} {jobs}\"",
        ),
        (
            "/proj/lib/lib.gcsl",
            "fn config() { { level = 3 } }\ndev.peios.kernel = \"there\"",
        ),
        (
            "/proj/app/app.gcsl",
            "import lib\nlevel = lib.config().level\nk = lib.dev.peios.kernel",
        ),
    ];
    let a = clean(files);
    assert_eq!(
        a.goes_to(MOD, "make().name", "name"),
        [format!("{MOD}:1:15")]
    );
    // Destructuring declares a local, and reads the field.
    let (local, access) = a.at(MOD, "let { name", "name");
    assert_eq!(access, Access::Declaration);
    assert_eq!(a.analysis.symbol(local).role, Role::Local);
    assert_eq!(
        a.goes_to(MOD, "let { name", "name"),
        [format!("{MOD}:3:7"), format!("{MOD}:1:15")]
    );
    assert_eq!(
        a.goes_to(MOD, "name; jobs }", "jobs"),
        [format!("{MOD}:3:13"), format!("{MOD}:1:30")]
    );
    // Across directories.
    let app = "/proj/app/app.gcsl";
    assert_eq!(
        a.goes_to(app, "config().level", "level"),
        ["/proj/lib/lib.gcsl:1:17"]
    );
    // Each name of a dotted declaration.
    assert_eq!(
        a.goes_to(app, "lib.dev.peios.kernel", "kernel"),
        ["/proj/lib/lib.gcsl:2:11"]
    );
    assert_eq!(
        a.goes_to(app, "lib.dev.peios.kernel", "peios"),
        ["/proj/lib/lib.gcsl:2:5"]
    );
    // The same on many threads.
    let threads = Threads(AtomicUsize::new(0));
    assert_eq!(
        format!("{:?}", module_with(files, &threads).analysis),
        format!("{:?}", a.analysis)
    );
}

#[test]
fn a_field_from_another_module_is_where_a_trail_goes_cold() {
    let a = clean(&[
        (MOD, "import \"../tools\"\nlevel = tools.config.level"),
        ("/tools/mod.gcsl", "config = { level = 3 }"),
    ]);
    let tools = "/tools/mod.gcsl";
    assert_eq!(
        a.goes_to(MOD, "config.level", "level"),
        [format!("{tools}:1:12")]
    );
    let level = a.symbol(tools, "{ level", "level");
    let places: Vec<(String, gcsl2::Cold)> = a
        .analysis
        .cold_places(level)
        .iter()
        .map(|place| (a.shown(place.span), place.kind))
        .collect();
    assert_eq!(
        places,
        [
            (format!("{MOD}:2:22"), gcsl2::Cold::FromOutside),
            (format!("{tools}:1:12"), gcsl2::Cold::LeavesModule),
        ]
    );
}

#[test]
fn a_declaration_in_a_file_with_no_expression_types_has_its_type() {
    let a = one("shown = 1.toString()\n");
    let method = a.symbol(MOD, "1.toString()", "toString");
    let declared = a.analysis.symbol(method).declared[0];
    assert!(a.sources.file(declared.file).name().starts_with('<'));
    // The file has no expression's type there.
    assert!(
        a.analysis
            .type_at_offset(declared.file, declared.range.start())
            .is_none()
    );
    assert_eq!(
        a.analysis.type_at(declared).map(|ty| &*ty.full),
        Some("(): String")
    );
}

#[test]
fn a_shortened_origin_walk_is_retried_from_another_path() {
    // Reaching Alias through Wrap first encounters Wrap again and stops.
    // The direct path must still reach Leaf, for both a fit and an erasure.
    let a = one("type Wrap<T> = { value: T }
type Leaf = { key: Int }
type Other = { key: Int }
type Alias = Wrap<Leaf>
type Target = Wrap<Other>
type Pair = { nested: Wrap<Alias>; direct: Alias }
type Result = { nested: Wrap<Target>; direct: Target }
fn convert(x: Pair): Result { x }
fn erase(x: Pair): Any { x }
");
    let key = a.symbol(MOD, "Leaf = { key", "key");
    let other = a.symbol(MOD, "Other = { key", "key");
    assert_eq!(a.analysis.linked_fields(key), [other]);
    let places = a.analysis.cold_places(key);
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].field, key);
    assert_eq!(places[0].kind, gcsl2::Cold::Any);
}

#[test]
fn a_field_can_name_a_recursive_alias_while_types_are_still_being_declared() {
    let a = one("type Tree = { tag: \"branch\"; children: List<Tree> }
type Box = { tree: Tree }
type Node<T> = { value: T; next: List<Node<T>> }
type Chain = { head: Node<Int> }
type Wrapper = { container: Box; chain: Chain }
");
    for (field, expected) in [
        ("tree", "Tree"),
        ("head", "Node<Int>"),
        ("container", "Box"),
        ("chain", "Chain"),
    ] {
        let ty = a
            .analysis
            .type_at(a.find(MOD, &format!("{field}:"), field))
            .unwrap();
        assert_eq!(&*ty.full, expected);
        assert_eq!(&*ty.widened, expected);
    }
}

#[test]
fn widening_a_shared_alias_keeps_generic_arguments_separate() {
    let a = one("type Wrap<T> = { item: T }
type Pair = { first: Wrap<Int>; second: Wrap<\"x\"> }
type Box = { pair: Pair }
");
    let ty = a.analysis.type_at(a.find(MOD, "pair:", "pair")).unwrap();
    assert_eq!(&*ty.full, "Pair");
    assert_eq!(
        &*ty.widened,
        "{ first: Wrap<Int>; second: { item: String } }"
    );
}

#[test]
fn wide_spreads_follow_the_last_source_and_local_overrides() {
    let fields = (0..64)
        .map(|i| format!("v{i} = {i}"))
        .collect::<Vec<_>>()
        .join("; ");
    let a = one(&format!(
        "base = {{ {fields} }}
later = {{ v32 = 100; v63 = 200 }}
copy = {{ ...base; ...later; v32 = 300 }}
result = copy.v31 + copy.v32 + copy.v63
"
    ));
    for (name, declaration) in [
        ("v31", "v31 = 31"),
        ("v32", "v32 = 300"),
        ("v63", "v63 = 200"),
    ] {
        assert_eq!(
            a.symbol(MOD, &format!("copy.{name}"), name),
            a.symbol(MOD, declaration, name),
        );
    }
}

#[test]
fn a_computed_key_reaches_each_origin_even_for_names_shared_across_a_union() {
    let a = one(
        "fn choose(x: { tag: \"a\"; value: Int } | { tag: \"b\"; label: String }, key: String) {
    x[key]
}
",
    );
    let key = a.find(MOD, "x[key]", "key");
    for (context, name) in [
        ("tag: \"a\"", "tag"),
        ("tag: \"b\"", "tag"),
        ("value: Int", "value"),
        ("label: String", "label"),
    ] {
        let field = a.symbol(MOD, context, name);
        let places = a.analysis.cold_places(field);
        assert_eq!(places.len(), 1, "{context}");
        assert_eq!(places[0].field, field);
        assert_eq!(places[0].kind, gcsl2::Cold::ComputedKey);
        assert_eq!(places[0].span, key);
    }
}

#[test]
fn cold_places_follow_linked_fields_in_order_and_skip_unrelated_fields() {
    let a = one("fn keyOf(item: { key: Int }): Int { item.key }
alpha = { key = 1 }
other = { key = 2 }
beta = { key = 3 }
total = keyOf(alpha) + keyOf(beta)
forgotten: Any = alpha
");
    let parameter = a.symbol(MOD, "item: { key", "key");
    let alpha = a.symbol(MOD, "alpha = { key", "key");
    let beta = a.symbol(MOD, "beta = { key", "key");
    let other = a.symbol(MOD, "other = { key", "key");
    for key in [alpha, beta, parameter] {
        let places: Vec<_> = a
            .analysis
            .cold_places(key)
            .into_iter()
            .map(|place| (place.field, place.kind))
            .collect();
        assert_eq!(
            places,
            [
                (alpha, gcsl2::Cold::LeavesModule),
                (alpha, gcsl2::Cold::Any),
                (beta, gcsl2::Cold::LeavesModule),
            ]
        );
    }
    let places = a.analysis.cold_places(other);
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].field, other);
}

#[test]
fn fields_given_a_type_are_linked_to_its_fields() {
    let a = one("fn show(p: { name: String }): String { p.name }
type Package = { name: String }
fn run(k: String) {
    let pkg = { name = \"y\"; jobs = 1 }
    let other = { name = \"x\" }
    let made = Package{ name = \"z\" }
    let shown = show(pkg) + show(other) + show(made)
    let j = pkg[\"jobs\"]
    let any: Any = { size = 2 }
    let computed = { label = \"l\"; $k = 1 }
    let read = other[k]
    let nested: { inner: { deep: Int } } = { inner = { deep = 1 } }
    [shown, j, any, computed, read, nested, outcome(), kept({ jobs = 2 })]
}
top = { exported = 1 }
fn outcome(): { result: Int } { { result = 1 } }
fn kept<T: { jobs: Int }>(pkg: T): T { pkg }
");
    let written = a.symbol(MOD, "p: { name", "name");
    let pkg = a.symbol(MOD, "{ name = \"y\"", "name");
    let other = a.symbol(MOD, "{ name = \"x\"", "name");
    let made = a.symbol(MOD, "Package{ name", "name");
    let declared = a.symbol(MOD, "Package = { name", "name");
    let mut linked = vec![pkg, other, made, declared];
    linked.sort();
    assert_eq!(a.analysis.linked_fields(written), linked, "{}", a.dump());
    // Linked through others.
    let mut from_pkg = vec![written, other, made, declared];
    from_pkg.sort();
    assert_eq!(a.analysis.linked_fields(pkg), from_pkg);
    let jobs = a.symbol(MOD, "jobs = 1", "jobs");
    assert!(a.analysis.linked_fields(jobs).is_empty());
    // In objects inside others, a declared result, and a bound.
    let linked = |written: (&str, &str), value: (&str, &str)| {
        let shown = written.0;
        let written = a.symbol(MOD, written.0, written.1);
        let value = a.symbol(MOD, value.0, value.1);
        assert_eq!(a.analysis.linked_fields(written), [value], "`{shown}`");
    };
    linked(("{ deep: Int }", "deep"), ("{ deep = 1 }", "deep"));
    linked(("{ inner: {", "inner"), ("{ inner = {", "inner"));
    linked(("{ result: Int }", "result"), ("{ result = 1 }", "result"));
    linked(("T: { jobs", "jobs"), ("{ jobs = 2 }", "jobs"));
    // A key known while checking is the field of that name.
    assert_eq!(a.at(MOD, "pkg[\"jobs\"]", "\"jobs\""), (jobs, Access::Read));
    assert!(a.analysis.cold_places(jobs).is_empty());
    // Where a rename could not follow.
    let kinds = |field: SymbolId| -> Vec<(String, gcsl2::Cold)> {
        a.analysis
            .cold_places(field)
            .iter()
            .map(|place| (a.shown(place.span), place.kind))
            .collect()
    };
    let size = a.symbol(MOD, "{ size = 2 }", "size");
    assert_eq!(kinds(size), [(format!("{MOD}:9:20"), gcsl2::Cold::Any)]);
    let label = a.symbol(MOD, "{ label", "label");
    assert_eq!(
        kinds(label),
        [(format!("{MOD}:10:36"), gcsl2::Cold::ComputedName)]
    );
    assert_eq!(
        kinds(other),
        [(format!("{MOD}:11:22"), gcsl2::Cold::ComputedKey)]
    );
    // Through the links, the field `other`'s is linked to.
    assert_eq!(
        kinds(written),
        [(format!("{MOD}:11:22"), gcsl2::Cold::ComputedKey)]
    );
    let exported = a.symbol(MOD, "{ exported", "exported");
    assert_eq!(
        kinds(exported),
        [(format!("{MOD}:15:9"), gcsl2::Cold::LeavesModule)]
    );
}
