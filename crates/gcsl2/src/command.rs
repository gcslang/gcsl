//! The private bridge to the `gcsl2 run` executable.

use std::path::Path;
use std::sync::Arc;

use crate::program::RunMode;
use crate::{
    Bindings, Files, Handle, Load, Loaded, MemoryHost, Options, Program, Request, RtType,
    Sequential, SourceMap, Want,
};

fn load(files: Arc<dyn Files>, options: Options, arguments: Vec<String>) -> Load<'static> {
    Load {
        files,
        options,
        module_name: None,
        jobs: &Sequential,
        bindings: Bindings::system(arguments),
    }
}

/// Load the command's expression or standard input.
pub fn load_text(name: &str, text: &str, options: Options, arguments: Vec<String>) -> Loaded {
    Program::text(
        load(Arc::new(MemoryHost::new()), options, arguments),
        &mut SourceMap::new(),
        name,
        text,
        RunMode::Command,
    )
}

/// Load a file with the standard bindings and a printable result.
pub fn load_file(
    files: Arc<dyn Files>,
    path: &Path,
    options: Options,
    arguments: Vec<String>,
) -> std::io::Result<Loaded> {
    Program::file_then(
        load(files, options, arguments),
        &mut SourceMap::new(),
        path,
        RunMode::Command,
        std::convert::identity,
    )
}

/// After completing the original result, ask for its debug form if the
/// program defines one. Otherwise the command can stream the value directly.
pub fn debug_result(program: &Program) -> Option<Request> {
    let shown = program.0.graph.debug_result(program.entry_place())?;
    Some(program.request(Want::Look(Handle::new(program, shown, RtType::String))))
}
