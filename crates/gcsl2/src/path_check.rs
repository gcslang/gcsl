//! The path check: two ways of checking a program, compared.
//!
//! A run checks its units' statements in place, and asks for a unit's
//! answer only where checking it in place would meet a unit being checked
//! that it reads; a check of a whole module takes every unit's answer,
//! asked for as jobs. See `docs/design/prelude-and-statements.md`. Both
//! must give what the other way would: the same diagnostics, the same
//! type, and the same value or failure.
//!
//! Under the feature `path-check`, with `GCSL2_PATH_CHECK` set, every
//! request checks its program the other way too and compares:
//!
//! - **a run, or a check of a file**, against one that takes every unit's
//!   answer, asked for through the request's engine, and every statement's
//!   of a unit whose statements are answered one at a time;
//! - **a check of a whole module**, against one that takes no unit's
//!   answer, checking every unit in place.
//!
//! A difference panics, after printing each diagnostic only one way gave.
//! With `GCSL2_PATH_CHECK_COUNTS` set as well, each comparison prints a
//! line to standard error with what it compared. For a test run, as the
//! runtime's cut check is:
//!
//! ```text
//! GCSL2_PATH_CHECK=1 cargo test --workspace --features gcsl2/path-check
//! ```
//!
//! Never for a build that is measured: each request is checked twice, and
//! a run's program is evaluated twice more, without a host.

use gcsl2_check::{Checked, Declared, ProgramAnswers, UnitAnswer, UnitId};
use gcsl2_diagnostics::{Diagnostic, FileId};

use crate::checked::{Program, Statement, UnitStatements};
use crate::files::Front;

/// Whether requests are checked both ways: see the [module
/// documentation](self).
pub(crate) fn enabled() -> bool {
    std::env::var_os("GCSL2_PATH_CHECK").is_some()
}

/// Notes one comparison, if `GCSL2_PATH_CHECK_COUNTS` asks.
fn count(what: &str, units: usize) {
    if std::env::var_os("GCSL2_PATH_CHECK_COUNTS").is_some() {
        eprintln!("path check: {what}, {units} unit answers");
    }
}

/// Checks the program a run checked, whose answers were `answers` and which
/// gave `checked`, again taking every unit's answer but the file run's
/// unit's, `entry`, and compares the two.
///
/// # Panics
///
/// If the two differ.
pub(crate) fn compare_run(
    front: &Front,
    declared: &std::sync::Arc<Declared>,
    answers: &ProgramAnswers,
    entry: UnitId,
    file: FileId,
    checked: &Checked,
) {
    let loaded = front
        .ask(&Program)
        .expect("a request gives its program before checking it");
    let mut all = ProgramAnswers {
        definitions: answers.definitions.clone(),
        units: Default::default(),
        statements: Default::default(),
    };
    for (unit, _) in loaded.modules.units() {
        if unit == entry || loaded.modules.prelude() == Some(unit) {
            continue;
        }
        let answer = front.ask(&UnitStatements(unit));
        if matches!(answer, UnitAnswer::Split) {
            for index in 0..declared.statement_count(unit) {
                if let Some(found) = front.ask(&Statement(unit, index)) {
                    all.statements.insert((unit, index), found);
                }
            }
        }
        all.units.insert(unit, answer);
    }
    let other = declared.check_program(entry, file, Some(&all));
    same_diagnostics(&checked.diagnostics, &other.diagnostics, "a run");
    assert_eq!(
        format!("{:?}", checked.ty),
        format!("{:?}", other.ty),
        "path check: a run's type differs when it takes every unit's answer"
    );
    assert_eq!(
        checked.program.is_some(),
        other.program.is_some(),
        "path check: a run's program is built one way and not the other"
    );
    if let (Some(first), Some(second)) = (&checked.program, &other.program) {
        if !first.listed_definitions().is_empty() || !second.listed_definitions().is_empty() {
            // Globals and type numbers belong to one linking. Compare the
            // declarations and the actual closures they lead to instead.
            let entries = |program: &gcsl2_runtime::ir::Program| {
                let graph = std::sync::Arc::new(gcsl2_runtime::Graph::new(program.clone()));
                program
                    .listed_definitions()
                    .iter()
                    .enumerate()
                    .map(|(index, def)| {
                        let Some(gcsl2_runtime::Value::Function(function)) =
                            graph.definition_entry(index).value()
                        else {
                            panic!("path check: a definition must be callable")
                        };
                        (
                            def.in_entry,
                            def.directory_file,
                            def.kind_key.clone(),
                            def.kind_name.clone(),
                            def.member.as_ref().map(ToString::to_string),
                            def.ty.to_string(),
                            function.name().to_owned(),
                            program.body(function.body()).definition(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                entries(first),
                entries(second),
                "path check: host definitions differ"
            );
        }
        let outcome = |program: &gcsl2_runtime::ir::Program| {
            gcsl2_runtime::evaluate(program.clone())
                .map(|value| value.to_string())
                .map_err(|error| format!("{error:?}"))
        };
        assert_eq!(
            outcome(first),
            outcome(second),
            "path check: a run's value differs when it takes every unit's answer"
        );
    }
    count("a run", all.units.len());
}

/// Checks the units of a module that a check of it found `found` in,
/// `units`, again without any unit's answer, and compares the two.
///
/// # Panics
///
/// If the two differ.
pub(crate) fn compare_module(
    declared: &std::sync::Arc<Declared>,
    answers: &ProgramAnswers,
    units: &[UnitId],
    found: &[Diagnostic],
) {
    let plain = ProgramAnswers {
        definitions: answers.definitions.clone(),
        units: Default::default(),
        statements: Default::default(),
    };
    let (other, _) = declared.analyze_units(units, Some(&plain));
    same_diagnostics(found, &other, "a module");
    count("a module", answers.units.len());
}

/// Asserts that `first` and `second` are the same diagnostics, in any
/// order, printing each that only one of them has first.
fn same_diagnostics(first: &[Diagnostic], second: &[Diagnostic], what: &str) {
    fn shown(diagnostics: &[Diagnostic]) -> Vec<(String, &Diagnostic)> {
        let mut shown: Vec<(String, &Diagnostic)> = diagnostics
            .iter()
            .map(|diagnostic| (format!("{diagnostic:?}"), diagnostic))
            .collect();
        shown.sort_by(|a, b| a.0.cmp(&b.0));
        shown
    }
    let (first, second) = (shown(first), shown(second));
    let keys = |shown: &[(String, &Diagnostic)]| -> Vec<String> {
        shown.iter().map(|(key, _)| key.clone()).collect()
    };
    let (first_keys, second_keys) = (keys(&first), keys(&second));
    if first_keys != second_keys {
        for (key, diagnostic) in &first {
            if !second_keys.contains(key) {
                eprintln!(
                    "path check: only as checked: {} at {:?}",
                    diagnostic.message, diagnostic.primary.span
                );
            }
        }
        for (key, diagnostic) in &second {
            if !first_keys.contains(key) {
                eprintln!(
                    "path check: only the other way: {} at {:?}",
                    diagnostic.message, diagnostic.primary.span
                );
            }
        }
        panic!("path check: {what}'s diagnostics differ the other way");
    }
}
