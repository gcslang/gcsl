//! The definitions a host can discover without requesting a file's value.

use std::path::Path;
use std::sync::Arc;

use gcsl2_runtime::ir::ListedDefinition;

use crate::{Callable, Definition, Handle, Program, RtType};

/// A declaration written with a kind, such as `test boots() { … }`.
#[derive(Clone, Debug)]
pub struct DefinitionEntry {
    /// Where the definition is declared, its name, properties and identity.
    pub definition: Definition,
    /// The module and declared name of the `defkind`, as `runner:test`.
    /// Just its name if the declaring module has no name.
    pub kind_key: Arc<str>,
    /// The declared name of the kind, as `Tool` for `Tool::C gcc()`.
    pub kind_name: Arc<str>,
    /// The enum member of a keyed kind, such as `Tool::C`.
    pub member: Option<RtType>,
    /// The entry, called with [`Want::Call`](crate::Want::Call).
    pub callable: Callable,
}

impl Program {
    /// Lists the top-level declarations written with a kind in the directory
    /// of the loaded file, or in that file alone if it stands alone.
    ///
    /// This includes file-private declarations, each at its own place. It
    /// excludes ordinary functions, imports, re-exports and definitions held
    /// by nested objects. Listing never calls a host operation or requests
    /// the file's value. Entries are made as the iterator advances.
    pub fn definitions(&self) -> impl Iterator<Item = DefinitionEntry> + '_ {
        self.entries(|d| d.in_entry)
    }

    /// Lists the declarations written with a kind in the loaded directory
    /// at `path`, including a library's if named. Uses the paths of the files
    /// given by the host. It loads no new files. An unknown directory gives
    /// no entries. See [`Self::definitions`] for what is listed.
    pub fn definitions_in<'a>(
        &'a self,
        path: &'a Path,
    ) -> impl Iterator<Item = DefinitionEntry> + 'a {
        self.entries(move |d| {
            d.directory_file
                .and_then(|file| self.0.paths.get(&file))
                .and_then(|file| file.parent())
                == Some(path)
        })
    }

    fn entries<'a>(
        &'a self,
        include: impl Fn(&ListedDefinition) -> bool + 'a,
    ) -> impl Iterator<Item = DefinitionEntry> + 'a {
        let graph = &self.0.graph;
        graph
            .program()
            .listed_definitions()
            .iter()
            .enumerate()
            .filter(move |(_, d)| include(d))
            .map(move |(index, d)| {
                let value = graph.definition_entry(index);
                let callable = Handle::new(self, value, d.ty.clone())
                    .callable()
                    .expect("a definition's entry is a function");
                let definition = callable
                    .definition()
                    .expect("a listed definition has a declaration");
                DefinitionEntry {
                    kind_key: d.kind_key.clone(),
                    kind_name: d.kind_name.clone(),
                    member: d.member.clone(),
                    definition,
                    callable,
                }
            })
    }
}
