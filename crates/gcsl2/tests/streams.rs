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
fn bounded_reads_share_the_cursor_and_never_decode_input() {
    check(
        b"\xff\0alpha\r\n\xe2\x98\x83",
        r#"
        let lines = io.stdin.lines()
        let bad = try io.stdin.readBytes(-1)
        assert bad is Error::InvalidArgument
        assert bad.parameter == "count"
        assert (try io.stdin.readBytes(9223372036854775808)) is Error::InvalidArgument
        assert io.stdin.readBytes(0).isEmpty()
        assert io.stdin.readBytes(2).hex() == "ff00"
        assert lines.next() == "alpha"
        assert io.stdin.readBytes(1).hex() == "e2"
        assert io.stdin.readBytes(9223372036854775807).hex() == "9883"
        assert io.stdin.readBytes(4).isEmpty()
        assert lines.next() == none
        assert (try io.stdout.readBytes(0)) is Error::Io
        assert (try io.stdin.writeBytes(Bytes.of([]))) is Error::Io
        io.stdin.close()
        assert (try io.stdin.readBytes(1)) is Error::Io
        io.stdout.close()
        assert (try io.stdout.writeBytes(Bytes.of([0]))) is Error::Io
    "#,
    )
}

#[test]
fn bounded_reads_continue_across_short_buffers() {
    let input = io::BufReader::with_capacity(1, io::Cursor::new(b"abcdef"));
    let bindings = Bindings::standard_with_streams(input, io::sink(), io::sink());
    system::check(
        bindings,
        r#"
        import "io"
        assert io.stdin.readBytes(4).toText() == "abcd"
        assert io.stdin.read() == "ef"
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
