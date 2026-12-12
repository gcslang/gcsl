//! `Bytes`, the type the runtime provides for binary data: its members,
//! its traits, its errors, its identity, and how a host gives and takes it.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, FromGcsl, Handle, HostData, Identity, Load, Loaded, MemoryHost, Options, Program,
    Sequential, SourceMap, Stop, Value, View, Want,
};

fn show(source: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run(&mut sources, "bytes", source);
    let diagnostics = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(diagnostics.is_empty(), "{source}\n{diagnostics}");
    outcome.value.expect("the program gave a value").to_string()
}

fn cases(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(show(source), *expected, "{source}");
    }
}

fn problems(source: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run(&mut sources, "bytes", source);
    assert!(outcome.value.is_none(), "{source}");
    render(&outcome.diagnostics, &sources, Color::Never)
}

fn load(bindings: Bindings, text: &str) -> Loaded {
    Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        text,
    )
}

fn program(loaded: Loaded) -> Program {
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.expect("a checked program")
}

fn request(program: &Program, want: Want) -> Handle {
    let mut request = program.request(want);
    loop {
        match request.run() {
            Stop::Finished(result) => return result.expect("the request succeeds"),
            Stop::Waiting(demands) => {
                let (send, receive) = std::sync::mpsc::channel();
                for demand in &demands {
                    let send = send.clone();
                    demand.on_settled(move || send.send(()).unwrap());
                }
                for _ in demands {
                    receive.recv().unwrap();
                }
            }
        }
    }
}

#[test]
fn bytes_are_made_from_text_integers_hex_and_base64() {
    cases(&[
        (r#""hé".toBytes()"#, r#"Bytes.fromHex("68c3a9")"#),
        ("Bytes.of([0, 127, 255])", r#"Bytes.fromHex("007fff")"#),
        ("Bytes.of([])", r#"Bytes.fromHex("")"#),
        (r#"Bytes.fromHex("0A0b")"#, r#"Bytes.fromHex("0a0b")"#),
        (r#"Bytes.fromHex("")"#, r#"Bytes.fromHex("")"#),
        (r#"Bytes.fromBase64("aGk=")"#, r#"Bytes.fromHex("6869")"#),
        (r#"Bytes.fromBase64("aGk")"#, r#"Bytes.fromHex("6869")"#),
        (r#"Bytes.fromBase64("_-8")"#, r#"Bytes.fromHex("ffef")"#),
        (r#"Bytes.fromBase64("+/8=")"#, r#"Bytes.fromHex("fbff")"#),
        (r#"Bytes.fromBase64("")"#, r#"Bytes.fromHex("")"#),
    ]);
}

#[test]
fn bytes_are_read_as_text_hex_and_base64() {
    cases(&[
        (r#""héllo".toBytes().toText()"#, r#""héllo""#),
        (r#"Bytes.of([0, 15, 255]).hex()"#, r#""000fff""#),
        (
            r#"[Bytes.of([]).base64(), Bytes.of([104]).base64(), Bytes.of([104, 105]).base64(), Bytes.of([104, 105, 33]).base64()]"#,
            r#"["", "aA==", "aGk=", "aGkh"]"#,
        ),
        (
            r#"[Bytes.of([251, 255]).base64(), Bytes.of([251, 255]).base64(urlSafe = true)]"#,
            r#"["+/8=", "-_8"]"#,
        ),
        (
            r#"[Bytes.of([104]).base64(urlSafe = true), Bytes.of([104, 105]).base64(urlSafe = true), Bytes.of([104, 105, 33]).base64(urlSafe = true)]"#,
            r#"["aA", "aGk", "aGkh"]"#,
        ),
        (
            r#"{ let b = Bytes.of([0, 1, 2, 250, 251, 252, 253, 254, 255]); Bytes.fromBase64(b.base64()) == b and Bytes.fromBase64(b.base64(urlSafe = true)) == b and Bytes.fromHex(b.hex()) == b }"#,
            "true",
        ),
    ]);
}

#[test]
fn hash_gives_each_algorithms_digest_in_hex() {
    cases(&[
        (
            r#""abc".hash()"#,
            r#""ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad""#,
        ),
        (
            r#""abc".toBytes().hash("sha512")"#,
            r#""ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f""#,
        ),
        (
            r#""abc".hash("sha1")"#,
            r#""a9993e364706816aba3e25717850c26c9cd0d89d""#,
        ),
        (
            r#""abc".hash(algorithm = "md5")"#,
            r#""900150983cd24fb0d6963f7d28e17f72""#,
        ),
        (
            r#"Bytes.of([]).hash("blake3")"#,
            r#""af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262""#,
        ),
    ]);
}

#[test]
fn bytes_have_a_length_and_are_indexed_and_sliced_as_a_list_is() {
    cases(&[
        (
            r#"let b = "é".toBytes()
               [b[..], b[-2..=-1], b[1..]]"#,
            r#"[Bytes.fromHex("c3a9"), Bytes.fromHex("c3a9"), Bytes.fromHex("a9")]"#,
        ),
        ("[Bytes.of([1, 2, 3]).len(), Bytes.of([]).len()]", "[3, 0]"),
        (
            "[Bytes.of([]).isEmpty(), Bytes.of([0]).isEmpty()]",
            "[true, false]",
        ),
        (
            "{ let b = Bytes.of([10, 20, 30]); [b[0], b[2], b[-1], b[-3]] }",
            "[10, 30, 30, 10]",
        ),
        (
            "{ let b = Bytes.of([10, 20, 30]); [b[1..3], b[1..], b[..1], b[0..=1], b[..-1], b[3..]] }",
            r#"[Bytes.fromHex("141e"), Bytes.fromHex("141e"), Bytes.fromHex("0a"), Bytes.fromHex("0a14"), Bytes.fromHex("0a14"), Bytes.fromHex("")]"#,
        ),
    ]);
}

#[test]
fn bytes_join_compare_and_are_equal_by_contents() {
    cases(&[
        (
            "[Bytes.of([1]) + Bytes.of([2, 3]), Bytes.of([]) + Bytes.of([4]), Bytes.of([5]) + Bytes.of([])]",
            r#"[Bytes.fromHex("010203"), Bytes.fromHex("04"), Bytes.fromHex("05")]"#,
        ),
        (
            r#"[Bytes.of([104, 105]) == "hi".toBytes(), Bytes.of([1]) != Bytes.of([1, 0]), Bytes.of([]) == Bytes.of([])]"#,
            "[true, true, true]",
        ),
        (
            "[Bytes.of([1, 2]) < Bytes.of([1, 3]), Bytes.of([1]) < Bytes.of([1, 0]), Bytes.of([2]) > Bytes.of([1, 255]), Bytes.of([7]) <= Bytes.of([7])]",
            "[true, true, true, true]",
        ),
        (
            "[Bytes.of([1]).compare(Bytes.of([2])), Bytes.of([2]).compare(Bytes.of([2])), Bytes.of([3]).compare(Bytes.of([2, 0]))]",
            "[-1, 0, 1]",
        ),
        (
            "{ let mut b = Bytes.of([1]); b += Bytes.of([2]); b }",
            r#"Bytes.fromHex("0102")"#,
        ),
    ]);
}

#[test]
fn bytes_are_an_iterable_of_integers() {
    cases(&[
        ("[...Bytes.of([0, 128, 255])]", "[0, 128, 255]"),
        (
            "{ let mut sum = 0; for byte in Bytes.of([1, 2, 3]) { sum += byte }; sum }",
            "6",
        ),
        (
            "{ let mut sum = 0; for at, byte in Bytes.of([7, 8]) { sum += at * byte }; sum }",
            "8",
        ),
        (
            "[255 in Bytes.of([1, 255]), 2 in Bytes.of([1]), 3 not in Bytes.of([])]",
            "[true, false, true]",
        ),
        ("Bytes.of([5, 6]).iterate()", "[5, 6]"),
    ]);
}

#[test]
fn bytes_are_a_type_to_test_mark_and_key_by() {
    cases(&[
        (
            "{ let x: Any = Bytes.of([1]); [x is Bytes, x is String, 1 is Bytes] }",
            "[true, false, false]",
        ),
        (
            "{ let x: Any = Bytes.of([1, 2]); if x is Bytes { x.len() } else { 0 } }",
            "2",
        ),
        (
            "type Digest = distinct Bytes\nlet d = Digest{ Bytes.of([1]) }\n[d, d.hex(), d is Digest, d == Digest{ Bytes.of([1]) }]",
            r#"[Digest{ Bytes.fromHex("01") }, "01", true, true]"#,
        ),
        (
            r#"{ let o = { [Bytes.of([1])] = "one"; [Bytes.of([2])] = "two" }; [o[Bytes.of([1])], Bytes.of([2]) in o, Bytes.of([3]) in o] }"#,
            r#"["one", true, false]"#,
        ),
    ]);
}

#[test]
fn a_key_of_equal_bytes_is_one_key() {
    let shown = problems(r#"{ [Bytes.of([1])] = "one"; ["\u{1}".toBytes()] = "again" }"#);
    assert!(
        shown.contains("DuplicateKey") || shown.contains("twice"),
        "{shown}"
    );
}

#[test]
fn bytes_show_as_the_call_that_makes_them_and_cannot_be_interpolated() {
    cases(&[
        (
            r#"Bytes.of([0, 255]).debugString()"#,
            r#""Bytes.fromHex(\"00ff\")""#,
        ),
        ("[Bytes.of([1])]", r#"[Bytes.fromHex("01")]"#),
    ]);
    insta::assert_snapshot!(problems(r#""{Bytes.of([1])}""#));
}

#[test]
fn bytes_compare_only_with_bytes() {
    insta::assert_snapshot!(problems(r#"[Bytes.of([1]) == [1], Bytes.of([1]) == "a"]"#));
}

#[test]
fn hash_takes_only_the_algorithms_it_knows() {
    insta::assert_snapshot!(problems(r#""a".hash("crc32")"#));
}

#[test]
fn failures_have_their_declared_members() {
    for (expression, member) in [
        ("Bytes.of([256])", "InvalidArgument"),
        ("Bytes.of([-1])", "InvalidArgument"),
        ("Bytes.of([10 ** 30])", "InvalidArgument"),
        (r#"Bytes.fromHex("abc")"#, "Parse"),
        (r#"Bytes.fromHex("zz")"#, "Parse"),
        (r#"Bytes.fromHex("0a 0b")"#, "Parse"),
        (r#"Bytes.fromHex("0x0a")"#, "Parse"),
        (r#"Bytes.fromBase64("a")"#, "Parse"),
        (r#"Bytes.fromBase64("aGk==")"#, "Parse"),
        (r#"Bytes.fromBase64("aG=k")"#, "Parse"),
        (r#"Bytes.fromBase64("AB==")"#, "Parse"),
        (r#"Bytes.fromBase64("+/9=")"#, "Parse"),
        (r#"Bytes.fromBase64("aGk h")"#, "Parse"),
        (r#"Bytes.fromBase64("====")"#, "Parse"),
        ("Bytes.of([104, 255]).toText()", "NotText"),
        ("Bytes.of([226, 130]).toText()", "NotText"),
        ("Bytes.of([1])[1]", "IndexOutOfRange"),
        ("Bytes.of([1])[-2]", "IndexOutOfRange"),
        ("Bytes.of([])[0]", "IndexOutOfRange"),
        ("Bytes.of([1])[0..2]", "SliceOutOfRange"),
        ("Bytes.of([1, 2])[2..1]", "SliceOutOfRange"),
    ] {
        let source = format!(
            "let result = try {{ {expression} }} catch err {{ else => err }}\nresult is Error::{member}"
        );
        assert_eq!(show(&source), "true", "{expression}");
    }
    cases(&[
        (
            "try { Bytes.of([1, 2, 300]) } catch err { Error::InvalidArgument => err }",
            r#"Error::InvalidArgument{ parameter = "values"; reason = "item 2 is not from 0 to 255" }"#,
        ),
        (
            "{ let b = Bytes.of([104, 105, 226, 130]); try { b.toText() } catch err { Error::NotText => err.position } }",
            "2",
        ),
        (
            "{ let b = Bytes.of([1, 2]); try { b[-3] } catch err { Error::IndexOutOfRange => err } }",
            r#"Error::IndexOutOfRange{ index = -3; length = 2; sequence = "bytes" }"#,
        ),
    ]);
}

#[test]
fn uncaught_invalid_argument() {
    insta::assert_snapshot!(problems("Bytes.of([1, 256])"));
}

#[test]
fn uncaught_parse_error() {
    insta::assert_snapshot!(problems(r#"Bytes.fromHex("abc")"#));
}

#[test]
fn uncaught_not_text() {
    insta::assert_snapshot!(problems("Bytes.of([104, 255]).toText()"));
}

#[test]
fn uncaught_index_out_of_range() {
    insta::assert_snapshot!(problems("Bytes.of([1, 2])[5]"));
}

#[test]
fn uncaught_slice_out_of_range() {
    insta::assert_snapshot!(problems("Bytes.of([1, 2])[1..5]"));
}

#[test]
fn a_runtime_type_is_declared_by_its_name_and_any_declaration_names_it() {
    // A file's own declaration names the prelude's type.
    assert_eq!(
        show(
            "extern \"builtin\" type Bytes\nfn f(b: Bytes): Bool { b is Bytes }\nf(\"a\".toBytes())"
        ),
        "true"
    );
    insta::assert_snapshot!(problems("extern \"builtin\" type Bites\n1"));
}

#[test]
fn a_host_cannot_bind_a_runtime_type() {
    struct Data;
    impl HostData for Data {
        fn identity(&self) -> Identity {
            Identity::from_bytes(b"data")
        }
        fn debug(&self) -> String {
            "Data".to_owned()
        }
    }
    let mut bindings = Bindings::new();
    bindings.extern_type::<Data>("test:Bytes");
    let loaded = load(bindings, "extern \"builtin\" type Bytes\n1");
    let shown = format!("{:?}", loaded.diagnostics);
    assert!(
        shown.contains("the host's binding `test:Bytes` names no declaration"),
        "{shown}"
    );
}

#[test]
fn a_program_that_names_no_bytes_still_has_their_methods() {
    assert_eq!(show(r#""hi".toBytes().hex()"#), r#""6869""#);
}

#[test]
fn bytes_are_identified_by_their_contents() {
    let program = program(load(
        Bindings::new(),
        "[Bytes.of([1, 2]), \"\\u{1}\\u{2}\".toBytes(), [1, 2], Bytes.of([2, 1])]",
    ));
    let root = request(&program, Want::Complete(program.root()));
    let Some(View::List(items)) = root.view() else {
        panic!("a list")
    };
    let identity = |handle: &Handle| handle.contents_identity().expect("computed in full");
    assert_eq!(identity(&items[0]), identity(&items[1]));
    assert_ne!(identity(&items[0]), identity(&items[2]));
    assert_ne!(identity(&items[0]), identity(&items[3]));
    let direct = program
        .handle(Value::Bytes(Arc::from(&[1u8, 2][..])))
        .expect("a host can give bytes");
    assert_eq!(Some(identity(&items[0])), direct.contents_identity());
    let Some(View::Bytes(bytes)) = items[1].view() else {
        panic!("bytes")
    };
    assert_eq!(&bytes[..], &[1, 2]);
}

#[test]
fn a_host_gives_and_takes_bytes_through_the_typed_interface() {
    let mut bindings = Bindings::new();
    bindings.function("test:reverse", |data: Vec<u8>| {
        data.into_iter().rev().collect::<Vec<u8>>()
    });
    bindings.function("test:shared", |data: Arc<[u8]>| -> Arc<[u8]> { data });
    bindings.function("test:fixed", || -> &'static [u8] { b"\x00\xffok" });
    let program = program(load(
        bindings,
        "extern fn reverse(data: Bytes): Bytes\n\
         extern fn shared(data: Bytes): Bytes\n\
         extern fn fixed(): Bytes\n\
         [reverse(\"abc\".toBytes()).toText(), shared(Bytes.of([7])), fixed()]",
    ));
    let root = request(&program, Want::Complete(program.root()));
    assert_eq!(
        Value::from_gcsl(&root).expect("computed").to_string(),
        r#"["cba", Bytes.fromHex("07"), Bytes.fromHex("00ff6f6b")]"#
    );
}

#[test]
fn a_typed_binding_must_agree_that_a_value_is_bytes() {
    // A list of integers is not bytes, either way.
    let mut bindings = Bindings::new();
    bindings.function("test:take", |data: Vec<i64>| data.len() as i64);
    let loaded = load(
        bindings,
        "extern fn take(data: Bytes): Int\ntake(Bytes.of([1]))",
    );
    let shown = format!("{:?}", loaded.diagnostics);
    assert!(
        shown.contains("`test:take` does not fit its declaration")
            && shown.contains("accepts [List(Int)]"),
        "{shown}"
    );
    let mut bindings = Bindings::new();
    bindings.function("test:take", |data: Vec<u8>| data.len() as i64);
    let loaded = load(bindings, "extern fn take(data: List<Int>): Int\ntake([1])");
    let shown = format!("{:?}", loaded.diagnostics);
    assert!(
        shown.contains("`test:take` does not fit its declaration")
            && shown.contains("accepts [Bytes]"),
        "{shown}"
    );
}

#[test]
fn every_method_is_pure() {
    let program = program(load(
        Bindings::nothing(),
        r#"[
    (s: String) => s.toBytes(), (s: String) => s.hash(), Bytes.of, Bytes.fromHex, Bytes.fromBase64,
    (b: Bytes) => b.len(), (b: Bytes) => b.isEmpty(), (b: Bytes) => b.toText(),
    (b: Bytes) => b.hex(), (b: Bytes) => b.base64(), (b: Bytes) => b.hash("md5"),
    (b: Bytes) => b[0], (b: Bytes) => b[1..], (b: Bytes) => b + b, (b: Bytes) => b < b,
    (b: Bytes) => b.compare(b), (b: Bytes) => b == b, (b: Bytes) => [...b], (b: Bytes) => 1 in b,
]"#,
    ));
    let root = request(&program, Want::Look(program.root()));
    let Some(View::List(items)) = root.view() else {
        panic!("a list of callables")
    };
    assert_eq!(items.len(), 19);
    for (index, handle) in items.into_iter().enumerate() {
        let handle = request(&program, Want::Look(handle));
        let Some(View::Callable(callable)) = handle.view() else {
            panic!("a callable at {index}")
        };
        assert_eq!(callable.is_pure(), Some(true), "callable {index}");
    }
}
