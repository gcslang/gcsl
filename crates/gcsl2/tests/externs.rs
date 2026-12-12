//! `extern` declarations: what is checked, what a program with them is
//! lowered to, and the uses of them each answer and program lists.
//!
//! Nothing here answers a user operation. The declarations tests defer
//! operations so they can run the parts that need no answers. The lowering is read from the program
//! checking gives, checked in place, as `Declared::check_program` with no
//! answers checks it, and with each top-level definition checked alone
//! and linked, as the engine checks it.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, FromGcsl, Load, MemoryHost, Options, Sequential, SourceMap, Stop, Value, Want, run,
};
use gcsl2_check::{Checked, Declared, ExternKind, Modules, Unit, UnitFile};
use gcsl2_runtime::ir::Program;

#[test]
fn an_operation_takes_its_first_default_by_position_or_uses_the_default() {
    let mut bindings = Bindings::nothing();
    bindings.function("test:echo", |value: i64| value);
    let loaded = gcsl2::Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        "extern fn echo(value: Int = 7): Int\n[echo(2), echo(), echo(value = 4)]",
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let Stop::Finished(Ok(value)) = program.request(Want::Complete(program.root())).run() else {
        panic!("the bound operation produces values");
    };
    assert_eq!(Value::from_gcsl(&value).unwrap().to_string(), "[2, 7, 4]");
}

/// The value of `text`, as it is shown. The program must run without any
/// diagnostic, not even a warning.
fn value(text: &str) -> String {
    let load = Load {
        files: Arc::new(MemoryHost::new()),
        options: Options::new(),
        module_name: None,
        jobs: &Sequential,
        bindings: Bindings::nothing(),
    };
    let loaded = gcsl2::Program::load_text(load, "input", text);
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let program = loaded.program.expect("a program");
    let Stop::Finished(Ok(value)) = program.request(Want::Complete(program.root())).run() else {
        panic!("`{text}` should run without using an operation");
    };
    Value::from_gcsl(&value).unwrap().to_string()
}

/// The rendered diagnostics for `text`, which must fail.
fn failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) => panic!("`{text}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

#[test]
fn primitive_declarations_and_gcsls_methods_leave_list_items_lazy() {
    assert_eq!(
        value(
            r#"import "builtins"
let extern "host" fn missing(): Int
let extern "host" type Ticket
let extern "builtin" fn listLength(xs: List<Any>): Int throws Error
[listLength([missing(), missing()]), builtins.listLength([missing()]),
    [missing()].len(), "aé🙂".len(), builtins.debugString({ x = 1 })]"#
        ),
        r#"[2, 1, 1, 3, "{{ x = 1 }}"]"#
    );
}

#[test]
fn primitive_declarations_are_checked_even_when_unreferenced() {
    for (declaration, diagnostic) in [
        (
            r#"extern "other" fn f(): Int"#,
            r#"an extern provider must be "host" or "builtin""#,
        ),
        (
            r#"extern "other" type Handle"#,
            r#"an extern provider must be "host" or "builtin""#,
        ),
        (
            r#"extern "builtin" type Handle"#,
            "there is no runtime type `Handle`",
        ),
        (
            r#"extern "builtin" fn missing(): Int"#,
            "there is no runtime primitive `missing`",
        ),
        (
            r#"extern "builtin" fn stringLength(text: String) -> Int"#,
            "a runtime primitive cannot be ordered",
        ),
        (
            r#"extern "builtin" fn stringLength(text: Int): Int"#,
            "does not fit the primitive",
        ),
        (
            r#"extern "builtin" fn stringLength(text: String): Bool"#,
            "does not fit the primitive",
        ),
        // A type parameter stands only for the primitive's `Any`, as in
        // `listLength<T>(xs: List<T>): Int`, which fits.
        (
            r#"extern "builtin" fn stringLength<T>(text: T): Int"#,
            "does not fit the primitive",
        ),
        (
            r#"extern "builtin" fn listLength<T>(xs: List<T>): T"#,
            "does not fit the primitive",
        ),
    ] {
        let shown = failure(&format!("{declaration}\n1"));
        assert!(shown.contains(diagnostic), "{shown}");
    }
}

#[test]
fn a_host_binding_cannot_name_an_unused_primitive() {
    let mut bindings = Bindings::nothing();
    bindings.function("test:stringLength", |_: String| 10_i64);
    let loaded = gcsl2::Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        "let extern \"builtin\" fn stringLength(text: String): Int\n1",
    );
    assert!(loaded.program.is_none());
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("names a runtime primitive")),
        "{:?}",
        loaded.diagnostics
    );
}

macro_rules! failures {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                insta::assert_snapshot!(failure($text));
            }
        )*
    };
}

failures! {
    extern_fn_without_its_result_type: "extern fn now()\nx = 1",
    extern_fn_parameter_without_a_type: "extern fn f(x): Int\nx = 1",
    extern_fn_with_a_body: "extern fn f(): Int { 1 }\nx = 1",
    extern_fn_that_throws_what_is_not_an_error: "extern fn f(): Int throws Int\nx = 1",
    extern_fn_inside_a_definition: "fn f(): Int {\n    extern fn g(): Int\n    1\n}\nx = f()",
    extern_type_inside_a_block: "x = {\n    extern type T\n    1\n}",
    extern_type_with_a_meaning: "extern type T = Int\nx = 1",
    extern_type_with_type_parameters: "extern type T<A>\nx = 1",
    extern_type_made_with_a_block: "extern type T\nx = T{ 1 }",
    trait_member_written_extern: "type W = trait { extern fn write(text: String) -> {} }\nx = 1",
    extern_types_fit_only_themselves: "extern type A\nextern type B\nfn f(a: A): B { a }\nfn g(a: A): Int { a }\nfn h(a: A): String { a + \"\" }\nx = 1",
    a_call_with_no_host: "extern fn now(): Int\nx = now() + 1",
    a_method_call_with_no_host: "extern type Handle\nextern fn open(path: String): Handle\nimpl Handle {\n    extern fn read() -> String\n}\nx = open(\"a\").read()",
    // A trait's member written `-> {}` requires a method that gives `{}`.
    a_lambda_that_changes_its_callers_bindings_given_to_an_operation: "extern type Handle\nextern fn each(xs: List<Int>, f: (Int): {}): {}\nimpl Handle {\n    extern fn visit(f: (Int): {}): {}\n}\nfn sum(h: Handle): Int {\n    let mut count = 0\n    let _a = each([1, 2], x => count += x)\n    let _b = each([3]) { x => count += x }\n    let _c = h.visit(x => count += x)\n    let _d = each([4], _x => {})\n    count\n}\nx = 1",
    trait_member_that_gives_nothing_is_required:"type Writer = trait {\n    fn write(text: String) -> {}\n}\nimpl Writer for Int {}\nx = 1",
}

#[test]
fn extern_patterns_can_declare_zero_or_several_names() {
    assert_eq!(
        value(
            "extern fn empty({}: {}, []: List<Int>): Int\n\
             extern fn parts({a; b}: {a: Int; b: Int}, [x, y]: [Int, Int]): Int\n\
             extern fn trailing(n: Int, {}: {}): Int\n1"
        ),
        "1"
    );
}

#[test]
fn extern_declarations_check_and_a_program_runs_without_calling_them() {
    let declarations = "extern type Handle
type Writer = trait {
    fn write(text: String) -> {}
}
impl Writer for Handle {
    extern fn write(text: String) -> {} throws Error::Io
}
type Error::Io = { path: String; reason: String }
extern fn open(path: String): Handle
extern fn compile<T>(source: String, flags: List<T> = []): String
let extern fn private(n: Int): Int
fn twice(h: Handle) -> {} { h.write(\"a\"); h.write(\"b\") }
fn shown(h: Handle): String { h.debugString() }
fn kept(h: Handle): Any { h }
";
    assert_eq!(value(&format!("{declarations}1")), "1");
    // A value of one fits only its own type, and `Any`.
    assert_eq!(
        value(
            "extern type A\nfn f(a: A): A? { a }\nfn g(a: A): Any { a }\nfn h(x: Any): Bool { x is A }\nh(1)"
        ),
        "false"
    );
    // In a trait, an ordered default method writes its result's type
    // before its body.
    assert_eq!(
        value(
            "type Log = trait {\n    fn log() -> Int { 1 }\n    fn other(): Int\n}\nimpl Log for Int { fn other(): Int { 2 } }\n5.log() + 5.other()"
        ),
        "3"
    );
}

/// A program of `text`, a file of a unit of its own, declared.
fn declared(text: &str) -> (Arc<Declared>, gcsl2_check::UnitId, gcsl2::FileId) {
    let mut sources = SourceMap::new();
    let file = sources.add("main.gcsl", text);
    let parse = gcsl2_syntax::parse(file, text);
    assert!(parse.diagnostics().is_empty(), "{:?}", parse.diagnostics());
    let prelude_file = sources.add("prelude.gcsl", gcsl2_check::PRELUDE);
    let prelude = gcsl2_syntax::parse(prelude_file, gcsl2_check::PRELUDE);
    let mut modules = Modules::new();
    let unit = modules.add(Unit {
        name: String::new(),
        files: vec![UnitFile {
            file,
            parse,
            prelude: None,
        }],
        parent: None,
        directory: false,
        declarations: None,
        shared: None,
    });
    let declared = Arc::new(Declared::new(modules, (prelude_file, &prelude)));
    (declared, unit, file)
}

/// The program `text` checks to, with no errors: checked in place, or,
/// if `apart` is set, with each top-level definition checked alone and
/// linked.
fn checked(text: &str, apart: bool) -> Checked {
    let (declared, unit, file) = declared(text);
    let answers: HashMap<_, _> = if apart {
        declared
            .definitions()
            .into_iter()
            .filter_map(|definition| {
                let answer = declared.check_definition(definition, None).ok()??;
                Some((definition, Arc::new(answer)))
            })
            .collect()
    } else {
        HashMap::new()
    };
    let checked = declared.check_program(unit, file, apart.then_some(&answers as _));
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.message.clone())
        .collect();
    assert!(errors.is_empty(), "{text}: {errors:?}");
    checked
}

#[test]
fn error_message_code_is_built_only_when_the_program_can_need_it() {
    for apart in [false, true] {
        for (text, needed) in [
            ("1", false),
            ("1 // 0", false),
            ("fn twice(x: Int): Int { x * 2 }\ntwice(3)", false),
            ("fn give(): Int { throw \"failed\" }\ngive", true),
            (
                "fn stop(): Never { abort Error::DivisionByZero{} }\nstop",
                true,
            ),
            ("extern fn job(): Int throws Error::Message\njob", true),
        ] {
            let program = checked(text, apart).program.unwrap();
            assert_eq!(
                program.message_body().is_some(),
                needed,
                "{text}, apart={apart}"
            );
        }
    }
}

/// Each operation node of the program, read from its debug form, which
/// the IR gives no other way to walk: the operation's name, and the slots
/// it reads, each as `up/slot`. A body's first slots are its inputs.
fn operation_nodes(program: &Program) -> Vec<String> {
    let shown = format!("{program:?}");
    let mut found: Vec<String> = shown
        .split("Operation { op: OpId(")
        .skip(1)
        .map(|node| {
            let (op, rest) = node.split_once(')').expect("an operation's number");
            let inputs = &rest[..rest.find(']').expect("its inputs")];
            let inputs: Vec<String> = inputs
                .split("SlotRef { up: ")
                .skip(1)
                .map(|slot| {
                    let (up, slot) = slot.split_once(", slot: Slot(").expect("a slot");
                    format!("{up}/{}", &slot[..slot.find(')').expect("its number")])
                })
                .collect();
            let op = program.operations()[op.parse::<usize>().expect("a number")]
                .name
                .clone();
            format!("{op} reads [{}]", inputs.join(", "))
        })
        .collect();
    // A definition checked alone, without the answers of those it uses,
    // checks them itself, so its fragment holds a copy of their bodies.
    found.sort();
    found.dedup();
    found
}

const PROGRAM: &str = "extern type Handle
type Error::Io = { path: String; reason: String }
extern fn open(path: String): Handle
extern fn compile<T>(source: String, flags: List<T> = []): String throws Error::Io
impl Handle {
    extern fn write(text: String) -> {}
}
fn build(name: String): String { compile(name) + compile(\"{name}.h\") }
fn both(): String { build(\"a\") + build(\"b\") }
fn handle(): Handle { open(\"log\") }
fn writes(h: Handle) -> {} { h.write(\"x\") }
x = both()
y = handle()
z = writes
";

/// An `extern fn`'s body's entry is its operation, which reads the body's
/// inputs, `this` first for a method; each is in the program's table
/// once, however many definitions use it and however they are checked.
#[test]
fn an_extern_fn_is_lowered_to_a_body_whose_entry_is_its_operation() {
    for apart in [false, true] {
        let checked = checked(PROGRAM, apart);
        // Each operation's declaration, by its name's place.
        let declared: Vec<&str> = checked
            .operations
            .iter()
            .map(|place| &PROGRAM[place.range])
            .collect();
        let program = checked.program.expect("no errors");
        let names: Vec<&str> = program
            .operations()
            .iter()
            .map(|operation| operation.name.rsplit('.').next().unwrap_or_default())
            .collect();
        assert_eq!(declared, names, "apart: {apart}");
        let mut table: Vec<String> = program
            .operations()
            .iter()
            .map(|operation| {
                format!(
                    "{} {} ({}) {} throws [{}]",
                    operation.name,
                    if operation.ordered { "->" } else { ":" },
                    operation
                        .params
                        .iter()
                        .map(|ty| format!("{ty}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    operation.result,
                    operation
                        .throws
                        .iter()
                        .map(|ty| format!("{ty}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            })
            .collect();
        table.sort();
        assert_eq!(
            table,
            [
                "Handle.write -> (Handle, String) {} throws []",
                "compile : (String, List<Any>) String throws [Error::Io]",
                "open : (String) Handle throws []",
            ],
            "apart: {apart}"
        );
        assert_eq!(
            operation_nodes(&program),
            [
                "Handle.write reads [0/0, 0/1]",
                "compile reads [0/0, 0/1]",
                "open reads [0/0]",
            ],
            "apart: {apart}"
        );
    }
}

/// A callable parameter of an `extern fn` is call-only unless it is
/// `escaping`, as any definition's is: its type says so, and a call of it
/// gives its value and, as it was given, the state a call-only one
/// carries, so that the code that calls it is lowered as for any other
/// definition. The operation's entry then reads the value from a slot.
/// A lambda given to it cannot change its caller's bindings: see
/// `a_lambda_that_changes_its_callers_bindings_given_to_an_operation`.
#[test]
fn an_extern_fn_takes_callables_as_any_definition_does() {
    let text = "extern fn each(xs: List<Int>, f: (Int): {}): {}
extern fn sealed<R>(escaping body: (): R): R
fn twice(): Int {
    let _done = each([1, 2], _x => {})
    sealed(() => 2)
}
x = twice
";
    for apart in [false, true] {
        let checked = checked(text, apart);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let program = checked.program.expect("no errors");
        let mut table: Vec<String> = program
            .operations()
            .iter()
            .map(|operation| {
                let params: Vec<String> =
                    operation.params.iter().map(|ty| format!("{ty}")).collect();
                format!("{}({})", operation.name, params.join(", "))
            })
            .collect();
        table.sort();
        assert_eq!(table, ["each(List<Int>, (Int): {})", "sealed((): Any)"]);
        assert_eq!(
            operation_nodes(&program),
            ["each reads [0/0, 0/1]", "sealed reads [0/0]"]
        );
    }
}

/// Each use of an `extern` declaration, a reference to an `extern fn` or
/// a name of an `extern type`, is listed with its place and the
/// declaration it names: by the answer of the definition it is in, and,
/// each once, by the program.
#[test]
fn the_uses_of_extern_declarations_are_listed() {
    let shown = |text: &str, uses: &[gcsl2_check::ExternUse]| -> Vec<String> {
        uses.iter()
            .map(|found| {
                let at = usize::from(found.at.range.start());
                let line = text[..at].matches('\n').count() + 1;
                let kind = match found.kind {
                    ExternKind::Fn => "fn",
                    ExternKind::Type => "type",
                };
                format!("{line}: {kind} {} `{}`", found.name, &text[found.at.range])
            })
            .collect()
    };
    let expected = [
        "3: type Handle `Handle`",
        "5: type Handle `Handle`",
        "8: fn compile `compile`",
        "8: fn compile `compile`",
        "10: type Handle `Handle`",
        "10: fn open `open`",
        "11: type Handle `Handle`",
        "11: fn Handle.write `h.write`",
    ];
    for apart in [false, true] {
        let checked = checked(PROGRAM, apart);
        let mut uses = shown(PROGRAM, &checked.externs);
        uses.sort_by_key(|line| line.split(':').next().unwrap().parse::<usize>().unwrap());
        assert_eq!(uses, expected, "apart: {apart}");
    }
    // Each answer lists those in its own definition.
    let (declared, ..) = declared(PROGRAM);
    let by_definition: Vec<(String, Vec<String>)> = declared
        .definitions()
        .into_iter()
        .filter_map(|definition| {
            let answer = declared.check_definition(definition, None).ok()??;
            let span = declared.definition_span(definition);
            let name = PROGRAM[span.range].to_string();
            let uses = shown(PROGRAM, &answer.externs);
            (!uses.is_empty()).then_some((name, uses))
        })
        .collect();
    assert_eq!(
        by_definition,
        [
            (
                "open".to_string(),
                vec!["3: type Handle `Handle`".to_string()]
            ),
            (
                "build".to_string(),
                vec![
                    "8: fn compile `compile`".to_string(),
                    "8: fn compile `compile`".to_string()
                ]
            ),
            (
                "handle".to_string(),
                vec![
                    "10: type Handle `Handle`".to_string(),
                    "10: fn open `open`".to_string()
                ]
            ),
            (
                "writes".to_string(),
                vec![
                    "11: type Handle `Handle`".to_string(),
                    "11: fn Handle.write `h.write`".to_string()
                ]
            ),
        ]
    );
}
