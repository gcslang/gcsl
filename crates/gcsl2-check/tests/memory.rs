//! What checking leaves alive once its result is dropped.
//!
//! A host keeps one process running for many requests, so whatever a check
//! declares must be freed with its result. A type that refers to itself
//! makes a cycle of references, which must be broken: see `ty::Meanings`.

use std::sync::{Arc, Weak};

use gcsl2_check::{PRELUDE, Ty, TypeDef, check};
use gcsl2_diagnostics::FileId;

/// Every declaration named in `ty`, its type arguments and its meaning,
/// each once.
fn declarations(ty: &Ty, found: &mut Vec<Arc<TypeDef>>) {
    match ty {
        Ty::Named(named) => {
            if found.iter().any(|def| Arc::ptr_eq(def, &named.def)) {
                return;
            }
            found.push(named.def.clone());
            for arg in &named.args {
                declarations(arg, found);
            }
            declarations(&named.def.target(), found);
        }
        Ty::List(item) => declarations(item, found),
        Ty::Object(object) => {
            for (_, field) in object.fields() {
                declarations(field, found);
            }
        }
        Ty::Union(members) | Ty::Tuple(members) => {
            for member in members.iter() {
                declarations(member, found);
            }
        }
        _ => {}
    }
}

/// Checks `text`, which must give a value of a declared type, and gives
/// how many of the declarations its type names are still alive once the
/// result of checking is dropped.
fn left_alive(text: &str) -> usize {
    let prelude_file = FileId::from_index(0);
    let prelude = gcsl2_syntax::parse(prelude_file, PRELUDE);
    let file = FileId::from_index(1);
    let parse = gcsl2_syntax::parse(file, text);
    let checked = check(file, &parse, (prelude_file, &prelude));
    assert!(
        checked.diagnostics.is_empty(),
        "`{text}` gave {:?}",
        checked.diagnostics
    );
    let mut found = Vec::new();
    declarations(&checked.ty, &mut found);
    assert!(
        !found.is_empty(),
        "`{text}` gives a value of no declared type"
    );
    let weak: Vec<Weak<TypeDef>> = found.iter().map(Arc::downgrade).collect();
    drop(found);
    drop(checked);
    weak.iter().filter(|def| def.upgrade().is_some()).count()
}

#[test]
fn a_type_is_freed_with_the_check() {
    assert_eq!(
        left_alive("type Version = { major: Int }\nlet v: Version = { major = 1 }\nv"),
        0
    );
}

#[test]
fn a_type_that_refers_to_itself_is_freed_with_the_check() {
    assert_eq!(
        left_alive(
            "type Tree = { children: List<Tree> }\nlet t: Tree = { children = [{ children = [] }] }\nt"
        ),
        0
    );
}

#[test]
fn types_that_refer_to_each_other_are_freed_with_the_check() {
    assert_eq!(
        left_alive(
            "type A = { b: List<B> }\ntype B = { a: List<A> }\nlet x: A = { b = [{ a = [{ b = [] }] }] }\nx"
        ),
        0
    );
}

#[test]
fn a_generic_type_that_refers_to_itself_is_freed_with_the_check() {
    assert_eq!(
        left_alive(
            "type Tree<T> = { value: T; children: List<Tree<T>> }\nlet t: Tree<Int> = { value = 1; children = [{ value = 2; children = [{ value = 3; children = [] }] }] }\nt"
        ),
        0
    );
}

#[test]
fn a_trait_that_refers_to_itself_is_freed_with_the_check() {
    assert_eq!(
        left_alive(
            "type Show = trait { fn show(): String }\nimpl Show for Int { fn show(): String { \"i\" } }\nimpl Show for List<Show> { fn show(): String { \"l\" } }\nlet s: Show = [1, [2, [3]]]\ns"
        ),
        0
    );
}

#[test]
fn a_type_whose_parameter_is_bounded_by_itself_is_freed_with_the_check() {
    // The bound is kept by the parameter, which the declaration keeps.
    assert_eq!(
        left_alive(
            "type Box<T: Box<Int> | Int> = { value: T }\nlet b: Box<Int> = { value = 1 }\nb"
        ),
        0
    );
}

#[test]
fn a_distinct_type_that_refers_to_itself_is_freed_with_the_check() {
    assert_eq!(
        left_alive(
            "type Chain = distinct { next: List<Chain> }\nlet c = Chain{ next = [Chain{ next = [] }] }\nc"
        ),
        0
    );
}
