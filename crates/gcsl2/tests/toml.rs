//! Pure TOML readers, writers and typed projections.
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{Bindings, Load, MemoryHost, Options, Program, Sequential, Stop, Want};

fn check(script: &str) {
    let text = format!("import \"toml\"\nimport Data, ToData from \"data\"\n{script}\ntrue");
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "config.gcsls",
        &text,
    );
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let program = loaded.program.unwrap();
    match program.request(Want::Complete(program.root())).run() {
        Stop::Finished(Ok(_)) => {}
        Stop::Finished(Err(failure)) => panic!(
            "{}",
            render(
                &[(*failure.diagnostic).clone()],
                program.sources(),
                Color::Never
            )
        ),
        Stop::Waiting(_) => panic!("the document must not require a host"),
    }
}

#[test]
fn data_preserves_table_order_numbers_and_quoted_keys() {
    check(
        r####"
import "json"
let source = r"""
z = 0xff
enabled = true
list = [0o10, 0b100, 10_000, -2, 2.5]
"a.b" = "preserved"
["$__toml_private_datetime"]
item = 'a table'
"""
let data: Data = toml.parse(source)
assert json.write(data) == r"""{"z":255,"enabled":true,"list":[8,4,10000,-2,2.5],"a.b":"preserved","$__toml_private_datetime":{"item":"a table"}}"""
assert toml.parse(toml.write(data)) == data
let limits = { low = -9223372036854775808; high = 9223372036854775807 }
assert toml.parse(toml.write(limits)) == limits
assert toml.parse("") == {}
assert toml.parse(toml.write({})) == {}
"####,
    );
}

#[test]
fn typed_tables_use_defaults_unions_and_checked_constructors() {
    check(
        r####"
type Name = sealed distinct String
fn Name(s: String): Name { Name{ s + "!" } }
type Plan = { jobs: Float; workers: List<{ name: Name; note: String? }> }
let source = r"""
jobs = 2
other = "extra"
[[workers]]
name = "a"
[[workers]]
name = "b"
note = "ready"
"""
assert (try toml.parse(source, into = Plan)) is Error::Mismatch
let plan: Plan = toml.parse(source, into = Plan, allowExtra = true)
assert plan.jobs == 2.0
assert plan.workers[0].note == none
assert plan.workers[1].name == Name{ "b!" }
type Choice = { side: "left"; l: Int } | { side: "right"; r: Int }
let chosen = toml.parse("side = 'right'\nr = 3", into = Choice)
assert chosen.side == "right"
let path = try toml.parse("jobs = 1\n[[workers]]\nname = 3", into = Plan) catch e {
    Error::Mismatch => e.path
    else => "wrong error"
}
assert path == "$.workers[0].name"
let extra = try toml.parse("jobs = 1\nworkers = []\n'a.b' = 2", into = Plan) catch e {
    Error::Mismatch => e.path
    else => "wrong error"
}
assert extra == r"""$["a.b"]"""
"####,
    );
}

#[test]
fn offset_timestamps_keep_the_instant_mark_and_local_temporal_values_are_text() {
    check(
        r####"
import Instant from "time"
type When = { at: Instant; local: String; date: String; clock: String }
let source = r"""
at = 1969-12-31T19:00:00.123456789-05:00
local = 1987-07-05T17:45:00
date = 1987-07-05
clock = 17:45:00
"""
let typed = toml.parse(source, into = When)
assert typed.at == Instant.parse("1970-01-01T00:00:00.123456789Z")
assert typed.local == "1987-07-05T17:45:00"
assert typed.date == "1987-07-05"
assert typed.clock == "17:45:00"
let data: Data = toml.parse(source)
assert data is When
type Nested = { at: Data }
let nested = toml.parse(source, into = Nested, allowExtra = true)
assert nested.at is Instant
type Minutes = { time: Instant }
let m = toml.parse("time = 1970-01-01 01:00+01:00", into = Minutes)
assert m.time == Instant.fromUnix(0)
let written = toml.write({ at = typed.at })
assert toml.parse(written) == { at = "1970-01-01T00:00:00.123456789Z" }
"####,
    );
}

#[test]
fn syntax_errors_include_the_source_position_and_format() {
    check(
        r####"
let bad = try toml.parse("ok = 1\nbroken = inf")
assert bad is Error::Syntax
assert bad.format == "toml"
assert bad.line == 2
assert bad.column == 10
assert bad.reason.contains("finite")
for invalid in ["x = nan", "x = 9223372036854775808", "x = 1\nx = 2", "[bad", "x = 2023-02-29"] {
    assert (try toml.parse(invalid)) is Error::Syntax
}
let deep = "x = " + "[".repeat(300) + "0" + "]".repeat(300)
assert (try toml.parse(deep)) is Error::Syntax
"####,
    );
}

#[test]
fn writing_reuses_to_data_without_evaluating_unused_fields() {
    check(
        r####"
type Package = distinct { name: String; unused: Int }
impl ToData for Package { fn toData(): Data { this.name } }
let package = Package{ name = "zlib"; unused = 1 // 0 }
let source = toml.write({ deps = [package]; data = "x".toBytes() })
assert toml.parse(source) == { deps = ["zlib"]; data = "eA==" }
for invalid in [true, [1,2], { x = none }, { [1] = true }, { n = 2 ** 80 }] {
    assert (try toml.write(invalid)) is Error::NotData
}
let path = try toml.write({ ["a.b"] = [1, Int] }) catch e { Error::NotData => e.path }
assert path == r"""$["a.b"][1]"""
"####,
    );
}

#[test]
fn timestamp_witnesses_must_have_a_constructible_instant_payload() {
    check(
        r####"
let extern "builtin" fn tomlRead(text: String, instant: Type): [Any] | { line: Int; column: Int; reason: String }
type Sealed = sealed distinct { nanoseconds: Int }
type Wrong = distinct { nanoseconds: String }
let source = "time = 1970-01-01T00:00:00Z"
assert tomlRead(source, Sealed) is { reason: String }
assert tomlRead(source, Wrong) is { reason: String }
"####,
    );
}
