//! Prepares the prelude's files when `gcsl2` is built: `src/prelude.gcsl`
//! and each `.gcsl` file in `src/prelude/`. Each is copied into
//! `OUT_DIR/prelude/`, with its syntax tree prepared beside it
//! ([`gcsl2_syntax::prepared`]), in a file of the same name ending
//! `.tree`; the crate includes both from there, so the text a program shows
//! is always the text its tree was parsed from. A file that does not parse
//! cleanly gets an empty tree, and is parsed when it is used, with its
//! diagnostics. See "Preparing the prelude when `gcsl2` is built" in
//! `docs/design/prelude-and-statements.md`.
//!
//! Beside them, in a file ending `.names.rs`, what the loader decides by
//! whether a program loads the file: the names it declares publicly, the
//! names it reads, the names of its `impl`s' members, and whether it
//! declares an `impl`, whether those are
//! all inherent or of its own private traits, and whether it imports
//! anything, as a `PreludeNames`, found from the same tree, so that a
//! process need not parse and walk the library's files to decide which it
//! loads. See "Loading the prelude's method files" and "Loading the method
//! files by need" in the same document.
//!
//! Cargo runs this again when a file of the prelude changes, and when
//! `gcsl2-syntax` does, since this is built with it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use gcsl2_diagnostics::FileId;
use gcsl2_syntax::ast::{ImplDecl, Import, Stmt};
use gcsl2_syntax::{Parse, SyntaxKind, SyntaxNode};

fn main() {
    println!("cargo::rerun-if-changed=src/prelude.gcsl");
    println!("cargo::rerun-if-changed=src/prelude");
    let out =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("prelude");
    std::fs::create_dir_all(&out).expect("the build's own directory can be written");
    let mut files = vec![PathBuf::from("src/prelude.gcsl")];
    let mut library: Vec<PathBuf> = std::fs::read_dir("src/prelude")
        .expect("the prelude's library is in src/prelude")
        .map(|entry| entry.expect("src/prelude can be listed").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "gcsl")
        })
        .collect();
    library.sort();
    files.extend(library);
    for path in files {
        prepare(&path, &out);
    }
}

/// Copies the file at `path` into `out`, with its tree prepared beside it.
fn prepare(path: &Path, out: &Path) {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read `{}`: {error}", path.display()));
    let parse = gcsl2_syntax::parse(FileId::from_index(0), &text);
    let prepared = gcsl2_syntax::prepared::prepare(&text, &parse).unwrap_or_else(|| {
        println!(
            "cargo::warning=`{}` does not parse cleanly, so it is parsed when it is used",
            path.display()
        );
        Vec::new()
    });
    let name = path.file_name().expect("a file has a name");
    let mut tree = name.to_owned();
    tree.push(".tree");
    let mut names = name.to_owned();
    names.push(".names.rs");
    write(&out.join(name), text.as_bytes());
    write(&out.join(tree), &prepared);
    write(&out.join(names), names_of(&parse).as_bytes());
}

/// What `parse`, a file of the prelude, declares and reads, as Rust: a
/// `PreludeNames`. A file that does not parse cleanly is parsed the same
/// way when it is used, so what is found here is what would be found then.
fn names_of(parse: &Parse) -> String {
    // The names its top-level statements declare publicly: as
    // `gcsl2_check::prelude_declarations` finds them, which a test of the
    // crate compares with these.
    let public: BTreeSet<String> = parse
        .root()
        .statements()
        .filter_map(|statement| {
            let name = match &statement {
                Stmt::Binding(binding) if binding.let_token().is_none() => match binding.prefix() {
                    Some(prefix) => prefix.names().first()?.clone(),
                    None => binding.name()?,
                },
                Stmt::FnDef(def) if def.let_token().is_none() => match def.prefix() {
                    Some(prefix) => prefix.names().first()?.clone(),
                    None => def.name()?,
                },
                Stmt::TypeDecl(decl) if decl.let_token().is_none() => match decl.prefix() {
                    Some(prefix) => prefix.names().first()?.clone(),
                    None => decl.names().first()?.clone(),
                },
                _ => return None,
            };
            name.text()
        })
        .collect();
    // Every name it reads, wherever it is.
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
    let impls: Vec<ImplDecl> = parse
        .root()
        .statements()
        .filter_map(|statement| match statement {
            Stmt::Impl(decl) => Some(decl),
            _ => None,
        })
        .collect();
    let declares_impl = !impls.is_empty();
    // The names of the members of its `impl`s, static ones included.
    let methods: BTreeSet<String> = impls
        .iter()
        .filter_map(ImplDecl::members)
        .flat_map(|members| {
            members
                .members()
                .filter_map(|def| def.name())
                .chain(members.static_values().filter_map(|value| value.name()))
                .collect::<Vec<_>>()
        })
        .filter_map(|name| name.text())
        .collect();
    // Whether every `impl` is inherent or of a trait private to the file.
    let private: BTreeSet<String> = parse
        .root()
        .statements()
        .filter_map(|statement| match statement {
            Stmt::TypeDecl(decl) if decl.let_token().is_some() => Some(decl.names()),
            _ => None,
        })
        .flatten()
        .filter_map(|name| name.text())
        .collect();
    let by_need = declares_impl
        && impls.iter().all(|decl| {
            decl.trait_ty().is_none_or(|ty| {
                trait_name(ty.syntax()).is_some_and(|name| private.contains(&name))
            })
        });
    let imports = parse
        .syntax()
        .descendants()
        .any(|node| Import::cast(node).is_some());
    let list = |names: &BTreeSet<String>| {
        names.iter().fold(String::new(), |mut list, name| {
            write!(list, "{name:?}, ").expect("writing to a string cannot fail");
            list
        })
    };
    format!(
        "PreludeNames {{ public: &[{}], reads: &[{}], methods: &[{}], declares_impl: {declares_impl}, by_need: {by_need}, imports: {imports} }}\n",
        list(&public),
        list(&reads),
        list(&methods),
    )
}

/// The name of the trait an `impl` is of, from the type written for it,
/// `node`: its first name, as `Ordering` in `Ordering<T>`.
fn trait_name(node: &SyntaxNode) -> Option<String> {
    let name = node
        .descendants()
        .find(|node| node.kind() == SyntaxKind::NameRef)?;
    let token = name.first_token()?;
    gcsl2_syntax::name::text(token.kind(), token.text())
        .ok()
        .map(str::to_owned)
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes)
        .unwrap_or_else(|error| panic!("cannot write `{}`: {error}", path.display()));
}
