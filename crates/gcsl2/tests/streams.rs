//! Pulling from a stream is ordered. Creating one consumes no input.
#[path = "support/system.rs"]
mod system;

use gcsl2::Bindings;
use std::io;

fn check(input: &[u8], source: &str) {
    let input = io::Cursor::new(input.to_vec());
    let bindings = Bindings::standard_with_streams(input, io::sink(), io::sink());
    system::check(bindings, &format!("import \"io\"\n{source}"))
}

#[test]
fn handles_and_streams_share_one_cursor() {
    check(
        b"one\r\n\nthree\nfour\nlast",
        r#"
        let lines = io.stdin.lines()
        assert lines.take(0) == []
        assert io.stdin.readLine() == "one"
        assert lines.take(2) == ["", "three"]
        assert io.stdin.readLine() == "four"
        assert lines.toList() == ["last"]
        assert lines.next() == none
        assert io.stdin.read() == ""
    "#,
    )
}

#[test]
fn breaking_and_taking_consume_only_the_requested_lines() {
    check(
        b"a\nb\nc\nd\n",
        r#"
        let lines = io.stdin.lines()
        for line in lines {
            if line == "b" { break }
        }
        let after = lines.next()
        assert after == "c"
        assert lines.take(20) == ["d"]
    "#,
    )
}

#[test]
fn each_runs_the_body_in_order() {
    check(
        b"a\nb\nc\nd\n",
        r#"
        let mut text = ""
        io.stdin.lines().each(line => { text += line })
        assert text == "abcd"
    "#,
    )
}

#[test]
fn closed_handles_reject_io_even_through_an_alias() {
    check(
        b"text",
        r#"
        assert not io.stdin.isTerminal()
        assert (try io.stdout.read()) is Error::Io
        assert (try io.stdin.write("no")) is Error::Io
        let lines = io.stdin.lines()
        io.stdin.close()
        io.stdin.close()
        assert (try lines.next()) is Error::Io
        io.stdout.flush()
        io.stdout.close()
        assert (try io.stdout.flush()) is Error::Io
    "#,
    )
}

#[test]
fn invalid_utf8_names_the_source_and_does_not_consume_the_next_line() {
    check(
        b"a\xff\nnext",
        r#"
        let err = try io.stdin.readLine()
        assert err is Error::NotText
        assert err.position == 1
        assert err.path == "stdin"
        assert io.stdin.read() == "next"
    "#,
    )
}
