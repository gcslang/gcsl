//! A profile observes a normal request, including time spent suspended.

use std::sync::{Arc, mpsc};

use gcsl2::{
    Answer, Bindings, EvaluationEvent, EvaluationProfile, Int, Load, MemoryHost, OperationCall,
    Options, Program, Sequential, Span, Stop, Value, View, Want,
};

fn program(bindings: Bindings, text: &str) -> Program {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        text,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.unwrap()
}

fn count(profile: &EvaluationProfile, event: EvaluationEvent) -> u64 {
    profile
        .sites()
        .iter()
        .filter(|s| s.event == event)
        .map(|s| s.count)
        .sum()
}

fn text(program: &Program, at: Span) -> &str {
    &program.sources().file(at.file).text()[std::ops::Range::<usize>::from(at.range)]
}

#[test]
fn the_first_read_explains_a_shared_value_and_an_unused_field_stays_lazy() {
    let program = program(
        Bindings::new(),
        "let obj = { used = 13 + 8; unused = 1 // 0 }\nlet n = obj.used\nn + n",
    );
    let mut profile = EvaluationProfile::default();
    let mut request = program.request(Want::Complete(program.root()));
    let Stop::Finished(Ok(value)) = request.run_profiled(&mut profile) else {
        panic!()
    };
    assert!(matches!(value.view(), Some(View::Int(n)) if n.to_i64() == Some(42)));
    let started = |s: &&gcsl2::EvaluationSite| s.event == EvaluationEvent::Started;
    let mut work = profile.sites().iter().filter(started);
    assert!(!work.clone().any(|s| text(&program, s.place) == "1 // 0"));
    let shared = work
        .find(|s| text(&program, s.place) == "obj.used")
        .unwrap();
    assert_eq!(shared.count, 1);
    assert!(
        shared
            .chain
            .iter()
            .any(|step| text(&program, step.span()) == "n"),
        "{shared:?}"
    );
    assert!(
        profile
            .sites()
            .iter()
            .any(|s| s.event == EvaluationEvent::Reused && text(&program, s.place) == "n")
    );
    let before = count(&profile, EvaluationEvent::Started);
    assert!(matches!(
        request.run_profiled(&mut profile),
        Stop::Finished(Ok(_))
    ));
    assert_eq!(count(&profile, EvaluationEvent::Started), before);
    let mut warm = EvaluationProfile::default();
    let mut next = program.request(Want::Complete(program.root()));
    assert!(matches!(
        next.run_profiled(&mut warm),
        Stop::Finished(Ok(_))
    ));
    assert_eq!(count(&warm, EvaluationEvent::Started), 0);
}

#[test]
fn work_started_to_discover_demands_counts_once_even_after_repeated_waits() {
    let (sent, received) = mpsc::channel();
    let mut bindings = Bindings::new();
    bindings.operation("test:read", move |call: &OperationCall<'_>| {
        let (pending, fulfil) = call.pending();
        sent.send(fulfil).unwrap();
        Answer::Pending(pending)
    });
    let program = program(
        bindings,
        "extern fn read(n: Int): Int\n[read(1), read(2), read(1)]",
    );
    let mut request = program.request(Want::Complete(program.root()));
    let mut profile = EvaluationProfile::default();
    for _ in 0..2 {
        let Stop::Waiting(demands) = request.run_profiled(&mut profile) else {
            panic!()
        };
        assert_eq!(demands.len(), 2);
        assert_eq!(count(&profile, EvaluationEvent::HostCall), 2);
        assert_eq!(count(&profile, EvaluationEvent::Pending), 2);
    }
    for _ in 0..2 {
        received.try_recv().unwrap().value(Value::Int(Int::from(9)));
    }
    assert!(matches!(
        request.run_profiled(&mut profile),
        Stop::Finished(Ok(_))
    ));
    assert_eq!(count(&profile, EvaluationEvent::HostCall), 2);
    assert_eq!(count(&profile, EvaluationEvent::Pending), 2);
    assert_eq!(profile.omitted(), 0);
}

#[test]
fn a_small_limit_reports_missing_events_even_when_the_request_fails() {
    let program = program(Bindings::new(), "let n = 0\n1 // n");
    let mut request = program.request(Want::Complete(program.root()));
    let mut profile = EvaluationProfile::new(1);
    assert!(matches!(
        request.run_profiled(&mut profile),
        Stop::Finished(Err(_))
    ));
    assert_eq!(profile.sites().len(), 1);
    assert!(profile.omitted() > 0);
}
