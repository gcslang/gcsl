//! Lists: views of their slots, and lengths that are computed only as far
//! as something asks.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, Handle, Load, MemoryHost, Options, Sequential, SourceMap, Stop, View, Want, run,
};

/// The value of `text`, as it is shown. The program must run without any
/// diagnostic, not even a warning.
fn value(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) if outcome.diagnostics.is_empty() => value.to_string(),
        _ => panic!(
            "`{text}` failed or warned:\n{}",
            render(&outcome.diagnostics, &sources, Color::Never)
        ),
    }
}

fn load(text: &str) -> gcsl2::Program {
    let loaded = gcsl2::Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("lists"),
            jobs: &Sequential,
            bindings: Bindings::new(),
        },
        "lists.gcsls",
        text,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.unwrap()
}

fn request(program: &gcsl2::Program, want: Want) -> Handle {
    let Stop::Finished(result) = program.request(want).run() else {
        panic!("a program with no host operations finishes")
    };
    result.unwrap()
}

/// The handles of the fields of the object `program` gives.
fn fields(program: &gcsl2::Program) -> Vec<Handle> {
    let root = request(program, Want::Look(program.root()));
    let Some(View::Object(fields)) = root.view() else {
        panic!("an object")
    };
    fields
        .into_iter()
        .map(|(_, field)| request(program, Want::Look(field)))
        .collect()
}

#[test]
fn explicit_next_on_a_list_takes_each_item_without_copying_the_rest() {
    // Each `next()` gives a view of the rest, so this is linear: copying
    // the rest for each item would take minutes.
    let text = "fn count(xs: Iterator<Int>): Int {
    let mut it = xs
    let mut n = 0
    let mut more = true
    while more {
        let step = it.next()
        if step is None { more := false } else { n += step[0]; it := step[1] }
    }
    n
}
count(for i in 0..10000 { i })";
    assert_eq!(value(text), "49995000");
}

#[test]
fn a_slice_has_the_contents_identity_of_a_copy_of_the_same_items() {
    let program = load("xs = [1 + 2, 4 + 5, 6, 7]\nslice = xs[1..3]\ncopy = [...xs[1..3]]");
    let fields = fields(&program);
    let (slice, copy) = (&fields[1], &fields[2]);
    assert_eq!(slice.contents_identity(), copy.contents_identity());
    let Some(View::List(items)) = slice.view() else {
        panic!("a list")
    };
    assert_eq!(items.len(), 2);
}

#[test]
fn slices_of_slices_read_the_items_of_the_list_they_were_taken_from() {
    assert_eq!(
        value(
            "let xs = [0, 1, 2, 3, 4, 5, 6, 7]\nlet a = xs[2..7]\nlet b = a[1..4]\n[b, b[-1], a[..2], b[1..], xs[8..]]"
        ),
        "[[3, 4, 5], 5, [2, 3], [4, 5], []]"
    );
}
