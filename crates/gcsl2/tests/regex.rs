//! Patterns and substitutions do not require a host.
#[path = "support/system.rs"]
mod system;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{Bindings, SourceMap};

fn check(script: &str) {
    system::check(Bindings::nothing(), script);
}

#[test]
fn literals_keep_backslashes_counts_and_unicode_classes() {
    check(
        r###"
let version: Regex = re"(\d{1,3})\.(\d{2})"
assert version.matches("123.45")
assert not version.matches("1234.45")
assert version.find("pkg-123.45")?.group(2) == "45"
assert re"\p{Letter}{2,}\x{21}".matches("àø!")
assert re"\{\d+\}".matches(r"{1}")
assert re"a|ab".matches("ab")
assert re"(?x)a # through the end".matches("a")
assert not re"(?m)^a$".matches("a\nb")
"###,
    );
}

#[test]
fn interpolations_match_literal_text_even_in_extended_mode() {
    check(
        r###"
let name = "a+b.$(x)[a]?# w"
let value = 42
let pattern = re"(?x)^{name}:{value}$"
assert pattern.matches(name + ":42")
assert not pattern.matches("ab!x:42")
let nested = "x"
assert re"\b{nested}\b".matches("x")
assert re"\b{start}x\b{end}".matches("x")
let flag = true
assert re"{flag}".matches("true")
assert re"^{"{nested}+"}$".matches("x+")
"###,
    );
}

#[test]
fn invalid_literals_are_diagnosed_before_execution() {
    let mut sources = SourceMap::new();
    let outcome = gcsl2::run(&mut sources, "literal", r#"false and re"(".matches("x")"#);
    let report = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(outcome.value.is_none(), "{report}");
    assert!(report.contains("invalid regular expression"), "{report}");
    assert!(report.contains("unclosed group"), "{report}");
}

#[test]
fn constructors_share_the_type_and_report_dynamic_failures() {
    check(
        r###"
import Regex from "regex"
let pattern: Regex = Regex("^foo$", ignoreCase = true, multiLine = true)
assert pattern.find("hey\nFOO\nend")?.text() == "FOO"
let source = "("
let failure = try Regex(source) catch e { Error::Pattern => e }
assert failure is Error::Pattern
assert failure.pattern == source
assert failure.reason.contains("unclosed group")
let part = "x+"
assert (try re"({part}".matches("") catch e { Error::Pattern => e.pattern }) == r"(x\+"
"###,
    );
    check(
        r###"
import "regex"
let value: regex.Regex = regex.Regex("a")
assert value.matches("a")
"###,
    );
}

#[test]
fn matches_preserve_code_point_offsets_and_optional_captures() {
    check(
        r###"
let pattern = re"(?P<major>\d+)(\.\d+)?"
let hits: List<Match> = pattern.findAll("π12🚲34.5")
assert hits.map(item => item.start()) == [1, 4]
assert hits.map(item => item.end()) == [3, 8]
let first = hits[0]
assert first.text() == "12"
assert first.group(0) == "12"
assert first.group("major") == first.group(1)
assert first.group(2) == none
assert first.groups() == ["12", none]
assert first.group(-1) == none
assert first.group(9999) == none
assert first.group("unknown") == none
assert hits[1].groups() == ["34", ".5"]
assert pattern.find("foo") == none
"###,
    );
}

#[test]
fn lazy_searches_advance_after_empty_matches_without_losing_context() {
    check(
        r###"
assert re"".findAll("aβ").map(m => m.start()) == [0, 1, 2]
assert re"a*".findAll("ab").map(m => m.end()) == [1, 2]
assert re"^.".findAll("abc").map(m => m.text()) == ["a"]
assert re"\b.".findAll("abc def").map(m => m.text()) == ["a", " ", "d"]
assert re"aa".findAll("aaa").len() == 1
assert re".".findAll("a".repeat(50000)).take(1)[0].text() == "a"
"###,
    );
}

#[test]
fn string_methods_accept_patterns_and_still_treat_strings_literally() {
    check(
        r###"
let text = "α12 β34"
let nums = re"\d+"
assert text.contains(nums)
assert not text.contains(r"\d+")
assert text.indexOf(nums) == 1
assert text.lastIndexOf(nums) == 5
assert text.indexOf(re"q") == none
assert text.lastIndexOf(re"q") == none
assert text.endsWith(nums)
assert not text.startsWith(nums)
assert text.removePrefix(nums) == text
assert text.removeSuffix(nums) == "α12 β"
assert "ab".endsWith(re"a|ab")
assert "zab".removeSuffix(re"a|ab") == "z"
assert text.startsWith(re"\pL")
assert text.removePrefix(re"\pL") == "12 β34"
assert text.split(nums) == ["α", " β", ""]
assert text.split(nums, limit = 2) == ["α", " β34"]
assert nums.split(text) == text.split(nums)
assert text.replace(nums, "!", limit = 0) == text
assert text.replace(nums, "!", limit = 1) == "α! β34"
assert "a.b".replace(".", "-") == "a-b"
"###,
    );
}

#[test]
fn replacements_expand_templates_and_splice_callback_results_literally() {
    check(
        r###"
let pattern = re"(?P<key>\w+)=(\d+)"
let text = "α=10, b=3!"
assert pattern.replace(text, r"$2:${key}$$") == "10:α$, 3:b$!"
assert text.replace(pattern, "$2/$1") == "10/α, 3/b!"
assert pattern.replace(text, m => "[{m.text()}]") == "[α=10], [b=3]!"
assert pattern.replace(text, _m => "$1") == "$1, $1!"
assert re"".replace("β", _m => "+") == "+β+"
assert re".".replace("", _m => "x") == ""
"###,
    );
}
