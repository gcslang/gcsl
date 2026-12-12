//! Time arithmetic and parsing work without a clock.
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, FromGcsl, Load, MemoryHost, Options, Program, Sequential, Stop, Value, Want,
};

fn check(source: &str) {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "time.gcsls",
        &format!("import Duration, Instant from \"time\"\n{source}\ntrue"),
    );
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let p = loaded.program.unwrap();
    let answer = match p.request(Want::Complete(p.root())).run() {
        Stop::Finished(Ok(answer)) => answer,
        Stop::Finished(Err(error)) => panic!(
            "{}",
            render(&[(*error.diagnostic).clone()], p.sources(), Color::Never)
        ),
        Stop::Waiting(_) => panic!("tried to reach a host\n{source}"),
    };
    assert!(matches!(Value::from_gcsl(&answer), Ok(Value::Bool(true))));
}

#[test]
fn exact_durations_round_trip_and_distinguish_instants() {
    check(
        r#"
        let d = Duration.parse("1h30m")
        assert d.inMinutes() == 90.0
        assert d.inHours() == 1.5
        assert d == Duration.hours(1) + Duration.minutes(30)
        assert "{d}" == "1h30m"
        assert Duration.parse("-0.25s") == -Duration.milliseconds(250)
        assert (d / 2).inSeconds() == 2700.0
        assert d / Duration.minutes(15) == 6.0
        assert (d * 0.5).inMinutes() == 45.0
        assert d < Duration.days(1)
        assert Duration.days(2).inDays() == 2.0
        assert Duration.seconds(1.25).inMilliseconds() == 1250.0
        let start = Instant.fromUnix(-1.5)
        assert start.unix() == -1.5
        let end = start + d
        assert end > start
        assert end - start == d
        assert end - d == start
        assert (try d / 0) is Error::DivisionByZero
    "#,
    );
}

#[test]
fn nanoseconds_survive_arithmetic_beyond_float_precision() {
    check(
        r#"
        let large = Duration.days(100000000)
        let ns = Duration.parse("0.000000001s")
        assert (large + ns) * 1.0 - large == ns
        assert (large + ns) / 1 - large == ns
        assert ns / 2 == ns
        assert -ns / 2 == -ns
        let mixed = Duration.parse("-2d1h30m5s4ms3us2ns")
        assert Duration.parse("{mixed}") == mixed
        assert "{Duration.seconds(0)}" == "0s"
        assert Instant.fromUnix(0) + ns - Instant.fromUnix(0) == ns
    "#,
    );
}

#[test]
fn malformed_quantities_and_subnanosecond_text_are_errors() {
    check(
        r#"
        for text in ["", "-", "ms", "1", "2.5", "2.s", "1.1ns", "1s2", "1s-2s", "1mx", "3😀"] {
            assert (try Duration.parse(text)) is Error::Parse
        }
        assert Instant.fromUnix(0).unix() == 0.0
    "#,
    );
}
