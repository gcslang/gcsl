//! Evaluate the same source with a bundled or a separately parsed prelude.

use std::sync::Arc;

use gcsl2::{FileId, SourceMap};
use gcsl2_check::{Declared, Modules, PreludeFile, Unit, UnitFile, prelude_declarations};
use gcsl2_runtime::Graph;
use gcsl2_syntax::Parse;

#[derive(Clone, Copy)]
pub enum Source<'a> {
    Bundled(&'a PreludeFile),
    Text(&'a str),
}

impl Source<'_> {
    fn register(self, sources: &mut SourceMap, name: &str) -> (FileId, Parse) {
        let text = match self {
            Self::Bundled(source) => source.text,
            Self::Text(text) => text,
        };
        let file = sources.add(name, text);
        let parse = match self {
            Self::Bundled(source) => source.parse(file),
            Self::Text(text) => gcsl2_syntax::parse(file, text),
        };
        (file, parse)
    }
}

pub fn graph(text: &str, prelude: Source<'_>, extra: Option<Source<'_>>) -> Arc<Graph> {
    let mut sources = SourceMap::new();
    let (file, parse) = Source::Text(text).register(&mut sources, "main.gcsl");
    let (language, prelude) = prelude.register(&mut sources, "prelude.gcsl");
    let mut modules = Modules::new();
    if let Some(extra) = extra {
        let (more, more_parse) = extra.register(&mut sources, "more.gcsl");
        let declarations = prelude_declarations(&[(language, &prelude), (more, &more_parse)]);
        let library = modules.add(Unit {
            name: "prelude".into(),
            files: vec![
                UnitFile {
                    file: language,
                    parse: prelude.clone(),
                    prelude: None,
                },
                UnitFile {
                    file: more,
                    parse: more_parse,
                    prelude: None,
                },
            ],
            parent: None,
            directory: false,
            declarations: Some(Arc::new(declarations)),
            shared: None,
        });
        modules.set_prelude(library);
    }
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
    let declared = Arc::new(Declared::new(modules, (language, &prelude)));
    let checked = declared.check_program(unit, file, None);
    assert!(
        !checked.diagnostics.iter().any(|d| d.is_error()),
        "{:?}",
        checked.diagnostics
    );
    Arc::new(Graph::new(checked.program.unwrap()))
}
