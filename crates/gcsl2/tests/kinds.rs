//! Kinds and properties: `defkind`, definitions written with their kind,
//! `kind@name`, property declarations and properties put on declarations.
//! They are parsed, and reported as not built yet.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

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
fn a_defkind_is_not_built() {
    insta::assert_snapshot!(failure(
        "defkind test<R>(name: String, body: () -> R) -> R { body() }\n1"
    ));
}

#[test]
fn a_definition_of_a_kind_is_not_built() {
    insta::assert_snapshot!(failure("test boots() { 1 }\nToolchain::C gcc() { 2 }\n1"));
}

#[test]
fn a_kinded_name_is_not_built() {
    insta::assert_snapshot!(failure(
        "let lib = {}\n[test@boots, lib.test@boots, Toolchain::C@gcc]"
    ));
}

#[test]
fn a_property_is_not_built() {
    insta::assert_snapshot!(failure(
        "property timeout(seconds: Int)\n#[timeout(30)]\nfn f(): Int { 1 }\nf()"
    ));
}

#[test]
fn properties_on_members_are_not_built() {
    insta::assert_snapshot!(failure(
        "type Shape = trait { #[pure] fn area(): Int }\nimpl Int { #[slow] fn twice(): Int { this * 2 }; test check() { 1 } }\n1"
    ));
}
