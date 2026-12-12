//! Show actual demand in a standalone script. Try
//! `cargo run -p gcsl2 --example why` for the built-in example, or
//! pass the path of a script. No system operations are bound.

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, EvaluationEvent, EvaluationProfile, FileId, Load, MemoryHost, Options, Program,
    Sequential, SourceMap, Span, Stop, TraceStep, Want,
};

const EXAMPLE: &str = "let object = { used = 13 + 8; unused = 1 // 0 }\nlet n = object.used\nn + n";

fn main() -> std::io::Result<ExitCode> {
    let (name, source) = match std::env::args().nth(1) {
        Some(name) => {
            let source = std::fs::read_to_string(&name)?;
            (name, source)
        }
        None => ("example.gcsls".to_owned(), EXAMPLE.to_owned()),
    };
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        &name,
        &source,
    );
    eprint!(
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let Some(program) = loaded.program else {
        return Ok(ExitCode::FAILURE);
    };
    let mut request = program.request(Want::Complete(program.root()));
    let mut profile = EvaluationProfile::default();
    let stop = request.run_profiled(&mut profile);
    let mut locations = Locations {
        sources: program.sources(),
        lines: HashMap::new(),
    };
    for site in profile.sites() {
        let event = match site.event {
            EvaluationEvent::Started => "computed",
            EvaluationEvent::Step => "ran step",
            EvaluationEvent::Reused => "reused",
            EvaluationEvent::HostCall => "called host",
            EvaluationEvent::Pending => "pending",
        };
        println!(
            "{:>5} × {event:<12} {}",
            site.count,
            locations.show(site.place)
        );
        for step in &site.chain {
            let reason = match step {
                TraceStep::Value(_) => "needed by",
                TraceStep::Call(_) | TraceStep::DefinedCall { .. } => "called by",
            };
            println!("        {reason:<12} {}", locations.show(step.span()));
        }
    }
    if profile.omitted() > 0 {
        eprintln!("{} more events at other sites", profile.omitted());
    }
    Ok(match stop {
        Stop::Finished(Ok(_)) => ExitCode::SUCCESS,
        Stop::Finished(Err(failure)) => {
            eprint!(
                "{}",
                render(
                    std::slice::from_ref(failure.diagnostic.as_ref()),
                    program.sources(),
                    Color::Never
                )
            );
            ExitCode::FAILURE
        }
        Stop::Waiting(demands) => {
            eprintln!(
                "Partial profile. Waiting for {} host answers.",
                demands.len()
            );
            ExitCode::FAILURE
        }
    })
}

struct Locations<'a> {
    sources: &'a SourceMap,
    lines: HashMap<FileId, Vec<usize>>,
}

impl Locations<'_> {
    fn show(&mut self, span: Span) -> String {
        let file = self.sources.file(span.file);
        let text = file.text();
        let lines = self.lines.entry(span.file).or_insert_with(|| {
            std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect()
        });
        let range = std::ops::Range::<usize>::from(span.range);
        let line = lines.partition_point(|&i| i <= range.start);
        let byte = range.start - lines[line - 1] + 1;
        let excerpt: String = text[range].chars().take(56).collect();
        format!("{}:{line}:{byte}  {excerpt:?}", file.name())
    }
}
