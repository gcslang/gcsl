//! Document order and exact types survive a JSON round trip.
use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

fn check(script: &str) {
    let text = format!("import \"json\"\nimport Data, ToData from \"data\"\n{script}\ntrue");
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "json.gcsls", &text);
    assert!(
        outcome.diagnostics.is_empty() && outcome.value.is_some(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
}

#[test]
fn integers_order_and_arbitrary_string_keys_survive_the_reader() {
    check(
        r####"
let original = r"""{"z":123456789012345678901234567890,"a":[null,true,false,1.0,-3,"λ"],"$serde_json::private::Number":"1"}"""
let parsed: Data = json.parse(original)
assert json.write(parsed) == original
assert json.parse("1e3") is Float
assert json.parse("1.0") is Float
assert json.parse("1000") is Int
assert json.parse("-184467440737095516170", into = Int) == -184467440737095516170
assert json.parse(r""" "\ud83d\ude00" """, into = String) == "😀"
assert json.write([1,2,3].map(n => n * 2)) == "[2,4,6]"
"####,
    );
}

#[test]
fn into_honors_union_order_and_optional_fields() {
    check(
        r####"
type Row = { x: Float; name: String?; size?: Int }
type Rows = List<Row>
let rows = json.parse(r"""[{"x": 3}]""", into = Rows)
assert rows[0].x + 0.5 == 3.5
assert rows[0].name == none
assert json.write(rows) == r"""[{"x":3.0,"name":null}]"""
type Pair = [Bool, String]
assert json.parse(r"""[true, "x"]""", into = Pair)[1] == "x"
type Choice = { left: Int } | { right: String }
let selected = json.parse(r"""{"right": "y", "left": 4}""", into = Choice, allowExtra = true)
assert json.write(selected) == r"""{"left":4}"""
type Suit = "red" | "blue"
assert (try json.parse(r""" "green" """, into = Suit)) is Error::Mismatch
type Name = distinct String
assert json.parse(r""" "west" """, into = Name) == Name{ "west" }
type Secret = sealed distinct String
assert (try json.parse(r""" "west" """, into = Secret)) is Error::Mismatch
"####,
    );
}

#[test]
fn syntax_shape_and_non_data_failures_name_their_location() {
    check(
        r####"
type Items = List<{ count: Int }>
let bad = try json.parse(r"""[{"count":"three"}]""", into = Items) catch e {
    Error::Mismatch => e.path
    else => "unexpected error"
}
assert bad == "$[0].count"
assert (try json.parse("[{{}}]", into = Items)) is Error::Mismatch
assert (try json.parse(r"""[{"count":1,"extra":2}]""", into = Items)) is Error::Mismatch
let line = try json.parse("[1,\n ?]") catch e { Error::Syntax => e.line; else => 0 }
assert line == 2
for invalid in ["", "12 34", "01", "1e9999", "null,", "[1,]", r""" "\ud800" """] {
    assert (try json.parse(invalid)) is Error::Syntax
}
let path = try json.write({ nested = [1, Int] }) catch e { Error::NotData => e.path }
assert path == "$.nested[1]"
assert (try json.write({ [1] = "x" })) is Error::NotData
"####,
    );
}

#[test]
fn the_writer_uses_nested_conversions_before_forcing_their_payload() {
    check(
        r####"
type Secret = distinct { id: Int; hidden: Int }
impl ToData for Secret { fn toData(): Data { this.id } }
let v = Secret{ id = 5; hidden = 1 // 0 }
assert json.write({ items = [v, "x".toBytes()] }) == r"""{"items":[5,"eA=="]}"""
assert json.write({ z = true; a = [1,2] }, indent = 2, sortKeys = true) == "{{\n  \"a\": [\n    1,\n    2\n  ],\n  \"z\": true\n}}"
"####,
    );
}

#[test]
fn standard_types_convert_even_inside_an_object_without_opening_a_file() {
    check(
        r#"
import File, Dir from "fs"
import Path from "path"
import Duration, Instant from "time"
assert json.write(Instant.fromUnix(0)) == "\"1970-01-01T00:00:00Z\""
let info = { entries = [Path("a"), File("b"), Dir("c")]; wait = Duration.milliseconds(250) }
assert json.write(info) == r"""{"entries":["a","b","c"],"wait":0.25}"""
assert Path("a").toData() == "a"
assert File("b").toData() == "b"
assert Dir("c").toData() == "c"
"#,
    );
}

#[test]
fn nested_documents_use_the_same_limit_on_read_and_write() {
    check(
        r####"
let deep = "[".repeat(128) + "0" + "]".repeat(128)
assert json.write(json.parse(deep)) == deep
let tooDeep = "[".repeat(129) + "]".repeat(129)
assert (try json.parse(tooDeep)) is Error::Syntax
assert (try json.write([1], indent = 2 ** 40)) is Error::NotData
assert (try json.write([1], indent = -1)) is Error::NotData
"####,
    );
}
