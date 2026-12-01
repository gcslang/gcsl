//! The names a unit shares: those its files declare publicly, with those
//! its `export`s add.
//!
//! What a unit shares depends on what the units its `export *`s name
//! share, which can depend on it in turn: two directories can each
//! `export *` from the other. So it is a fixed point, over a group of
//! units that reach each other through `export *`. [`share`] finds it, for
//! any such group: the `gcsl2` crate gives it one strongly connected
//! component at a time, as a remembered answer, and the checker, given
//! units without those answers, gives it every unit at once. The two agree
//! because what a unit shares is defined without any order of work:
//!
//! - **Which names.** Its own public names, every name an `export` names,
//!   and every name each unit its `export *`s lead to shares: the least
//!   such sets, which no order of finding them changes.
//! - **Where each is.** An own name is where its file declares it. Any
//!   other is where the first `export` that shares it is written, first in
//!   the order the unit's statements are checked: for `export * from a`,
//!   the path `a`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use gcsl2_diagnostics::{FileId, Span};
use gcsl2_syntax::Parse;
use gcsl2_syntax::ast::{Import, ImportPath, Stmt, StringPart};

use crate::module::Declarations;

/// What one `export` of a unit shares, with the units it leads to named
/// by `K`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Export<K> {
    /// These names, each where it is written.
    Names(Vec<(Arc<str>, Span)>),
    /// Every name the unit its path leads to shares, if it leads to one,
    /// as `export * from a` does, written at the path's place.
    All(Option<K>, Span),
}

/// The names a unit shares, each where it is declared or exported: see the
/// [module documentation](self).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Shared {
    /// Each name and where it is, ordered by name.
    pub(crate) public: Vec<(Arc<str>, Span)>,
}

impl Shared {
    /// What a unit whose files declare `declarations`, and that exports
    /// nothing, shares.
    pub fn own(declarations: &Declarations) -> Self {
        let mut public = declarations.public.clone();
        public.sort_by(|(a, _), (b, _)| a.cmp(b));
        Self { public }
    }
}

/// The `export`s of a unit, whose files are `files`, each with its syntax
/// tree, in the unit's order, and which declare `declarations`: each
/// with the file it is in, in the order the unit's statements are
/// checked.
pub fn exports_of(
    files: &[(FileId, &Parse)],
    declarations: &Declarations,
) -> Vec<(FileId, Import)> {
    if !declarations.exports {
        return Vec::new();
    }
    let statements: Vec<Vec<Stmt>> = files
        .iter()
        .map(|(_, parse)| parse.root().statements().collect())
        .collect();
    declarations
        .order
        .iter()
        .filter_map(
            |&(file, index)| match &statements[file as usize][index as usize] {
                Stmt::Import(import) if import.is_export() => {
                    Some((files[file as usize].0, import.clone()))
                }
                _ => None,
            },
        )
        .collect()
}

/// What `import`, an `export` written in file `file`, shares, given
/// `target`, the unit its path leads to, if it leads to one, and whether
/// that unit is a directory.
pub fn export_of<K>(file: FileId, import: &Import, target: Option<(K, bool)>) -> Export<K> {
    let Some(path) = import.path() else {
        return Export::Names(Vec::new());
    };
    let path_span = Span::new(file, path.syntax().text_range());
    if !import.has_from() {
        let lone = target.as_ref().is_some_and(|(_, directory)| !directory);
        let name = match import.alias() {
            Some(alias) => alias
                .text()
                .map(|text| (text, Span::new(file, alias.syntax().text_range()))),
            None => bound_name(&path, lone).map(|text| (text, path_span)),
        };
        return Export::Names(
            name.map(|(text, span)| (text.into(), span))
                .into_iter()
                .collect(),
        );
    }
    if import.star().is_some() {
        return Export::All(target.map(|(target, _)| target), path_span);
    }
    Export::Names(
        import
            .items()
            .iter()
            .filter_map(|item| {
                let shown = item.alias().or_else(|| item.name())?;
                let text = shown.text()?;
                Some((text.into(), Span::new(file, shown.syntax().text_range())))
            })
            .collect(),
    )
}

/// The name an import of `path` binds when it has no `as`: the path's last
/// segment, without the extension if it leads to a file that stands alone
/// (`lone`).
pub(crate) fn bound_name(path: &ImportPath, lone: bool) -> Option<String> {
    let text = match path.unquoted() {
        Some(text) => text,
        None => path
            .string()?
            .parts()
            .map(|part| match part {
                StringPart::Text(token) => token.text().to_owned(),
                StringPart::Interpolation(_) => String::new(),
            })
            .collect(),
    };
    let last = text
        .trim_end_matches('/')
        .rsplit('/')
        .next()?
        .trim_matches('`');
    let name = match last.rsplit_once('.') {
        Some((stem, _)) if lone => stem,
        _ => last,
    };
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}

/// A unit of a group [`share`] works out together: its name, what its
/// files declare, and its `export`s, in the order its statements are
/// checked.
pub struct Member<'a, K> {
    /// Its name, as its `export *`s and those of the others name it.
    pub key: K,
    /// What its files declare.
    pub declarations: &'a Declarations,
    /// Its `export`s, in the order its statements are checked.
    pub exports: &'a [Export<K>],
}

/// What each of `members` shares, in their order: see the [module
/// documentation](self). `outside` is what each unit outside the group
/// that one of their `export *`s leads to shares.
///
/// # Panics
///
/// If an `export *` leads to a unit neither in the group nor in
/// `outside`.
pub fn share<K: Ord + Clone>(
    members: &[Member<'_, K>],
    outside: &BTreeMap<K, Arc<Shared>>,
) -> Vec<Shared> {
    let index: BTreeMap<&K, usize> = members
        .iter()
        .enumerate()
        .map(|(at, member)| (&member.key, at))
        .collect();
    // Which names, as the least fixed point.
    let mut names: Vec<BTreeSet<Arc<str>>> = members
        .iter()
        .map(|member| {
            let own = member
                .declarations
                .public
                .iter()
                .map(|(name, _)| name.clone());
            let named = member.exports.iter().flat_map(|export| match export {
                Export::Names(names) => names.iter().map(|(name, _)| name.clone()).collect(),
                Export::All(..) => Vec::new(),
            });
            own.chain(named).collect()
        })
        .collect();
    let outside_names = |target: &K| -> Vec<Arc<str>> {
        outside
            .get(target)
            .expect("a unit an export leads to is in the group or outside it")
            .public
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    };
    loop {
        let mut added = false;
        for (at, member) in members.iter().enumerate() {
            for export in member.exports {
                let Export::All(Some(target), _) = export else {
                    continue;
                };
                let found: Vec<Arc<str>> = match index.get(target) {
                    Some(&other) => names[other].iter().cloned().collect(),
                    None => outside_names(target),
                };
                for name in found {
                    added |= names[at].insert(name);
                }
            }
        }
        if !added {
            break;
        }
    }
    // Where each is: its own declaration, or the first export sharing it.
    members
        .iter()
        .map(|member| {
            let mut public: HashMap<Arc<str>, Span> =
                member.declarations.public.iter().cloned().collect();
            for export in member.exports {
                let shared: Vec<(Arc<str>, Span)> = match export {
                    Export::Names(names) => names.clone(),
                    Export::All(Some(target), span) => match index.get(target) {
                        Some(&other) => names[other]
                            .iter()
                            .map(|name| (name.clone(), *span))
                            .collect(),
                        None => outside_names(target)
                            .into_iter()
                            .map(|name| (name, *span))
                            .collect(),
                    },
                    Export::All(None, _) => Vec::new(),
                };
                for (name, span) in shared {
                    public.entry(name).or_insert(span);
                }
            }
            let mut public: Vec<(Arc<str>, Span)> = public.into_iter().collect();
            public.sort_by(|(a, _), (b, _)| a.cmp(b));
            Shared { public }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use gcsl2_diagnostics::{TextRange, TextSize};

    use super::*;

    /// A place of its own for each number.
    fn at(n: u32) -> Span {
        Span::new(
            FileId::from_index(0),
            TextRange::new(TextSize::from(n), TextSize::from(n + 1)),
        )
    }

    fn declaring(names: &[(&str, u32)]) -> Declarations {
        Declarations {
            public: names
                .iter()
                .map(|(name, n)| ((*name).into(), at(*n)))
                .collect(),
            order: Vec::new(),
            exports: true,
        }
    }

    fn names(shared: &Shared) -> Vec<(&str, Span)> {
        shared
            .public
            .iter()
            .map(|(name, span)| (&**name, *span))
            .collect()
    }

    /// Whatever order a group's members are given in, each shares the
    /// same names, each where its first `export` sharing it is written.
    #[test]
    fn the_first_export_sharing_a_name_gives_its_place() {
        // `u`: `export * from a` (1), then `export x` (2). `a`: `export *
        // from c` (3). `c` declares `x` (4). So `x` reaches `u` by both of
        // its exports, and the first is the star, though `a` has `x` only
        // through `c`.
        let none = declaring(&[]);
        let c = declaring(&[("x", 4)]);
        let u_exports = [
            Export::All(Some("a"), at(1)),
            Export::Names(vec![("x".into(), at(2))]),
        ];
        let a_exports = [Export::All(Some("c"), at(3))];
        let u = Member {
            key: "u",
            declarations: &none,
            exports: &u_exports,
        };
        let a = Member {
            key: "a",
            declarations: &none,
            exports: &a_exports,
        };
        let c = Member {
            key: "c",
            declarations: &c,
            exports: &[],
        };
        let together = share(&[u, a, c], &BTreeMap::new());
        assert_eq!(names(&together[0]), [("x", at(1))]);
        assert_eq!(names(&together[1]), [("x", at(3))]);
        assert_eq!(names(&together[2]), [("x", at(4))]);
        // The same, given the other way round, or a component at a time.
        let u = Member {
            key: "u",
            declarations: &none,
            exports: &u_exports,
        };
        let a = Member {
            key: "a",
            declarations: &none,
            exports: &a_exports,
        };
        let c_declared = declaring(&[("x", 4)]);
        let c = Member {
            key: "c",
            declarations: &c_declared,
            exports: &[],
        };
        let reversed = share(&[c, a, u], &BTreeMap::new());
        assert_eq!(reversed[2], together[0]);
        let c = Arc::new(
            share(
                &[Member {
                    key: "c",
                    declarations: &c_declared,
                    exports: &[],
                }],
                &BTreeMap::new(),
            )
            .remove(0),
        );
        let a = Member {
            key: "a",
            declarations: &none,
            exports: &a_exports,
        };
        let a = Arc::new(share(&[a], &BTreeMap::from([("c", c)])).remove(0));
        let u = Member {
            key: "u",
            declarations: &none,
            exports: &u_exports,
        };
        let alone = share(&[u], &BTreeMap::from([("a", a)]));
        assert_eq!(alone[0], together[0]);
    }

    /// Two units that each `export *` from the other share each other's
    /// names, and their own stay where they are declared.
    #[test]
    fn units_that_export_from_each_other_share_both() {
        let a_declared = declaring(&[("x", 1)]);
        let b_declared = declaring(&[("y", 2)]);
        let a_exports = [Export::All(Some("b"), at(3))];
        let b_exports = [Export::All(Some("a"), at(4))];
        let shared = share(
            &[
                Member {
                    key: "a",
                    declarations: &a_declared,
                    exports: &a_exports,
                },
                Member {
                    key: "b",
                    declarations: &b_declared,
                    exports: &b_exports,
                },
            ],
            &BTreeMap::new(),
        );
        assert_eq!(names(&shared[0]), [("x", at(1)), ("y", at(3))]);
        assert_eq!(names(&shared[1]), [("x", at(4)), ("y", at(2))]);
    }
}
