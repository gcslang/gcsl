//! Check the domain of the results without relying on any particular draw.
#[path = "support/system.rs"]
mod system;

use gcsl2::Bindings;

fn check(body: &str) {
    system::check(
        Bindings::system(Vec::new()),
        &format!("import \"random\"\n{body}"),
    )
}

#[test]
fn numbers_respect_direction_stride_boundaries_and_wide_integers() {
    check(
        r#"
        assert (try random.int(4..4)) is Error::InvalidArgument
        assert random.int(3..4) == 3
        let big = 2 ** 256
        for _i in 0..20 {
            let n = random.int((12..0).step(-3))
            assert n in [12, 9, 6, 3]
            let wide = random.int((-big)..big)
            assert wide >= -big and wide < big
            let f = random.float()
            assert f >= 0.0 and f < 1.0
        }
    "#,
    )
}

#[test]
fn shuffle_is_a_permutation_and_does_not_force_its_items() {
    check(
        r#"
        assert random.choice([]) == none
        assert random.choice(["a"]) == "a"
        assert random.shuffle([]) == []
        assert random.shuffle([none]) == [none]
        let values = [1, 2, 2, 3]
        assert random.shuffle(values).sort() == values
        let bad = 1 / 0
        assert random.shuffle([bad, bad]).len() == 2
        assert (try random.shuffle([1 / 0])[0]) is Error::DivisionByZero
    "#,
    )
}

#[test]
fn token_lengths_are_hex_digits_not_bytes() {
    check(
        r#"
        assert random.token().len() == 32
        assert random.token(length = 0) == ""
        let token = random.token(length = 19)
        assert token.len() == 19
        for c in token { assert "0123456789abcdef".contains(c) }
        assert (try random.token(length = -1)) is Error::InvalidArgument
        assert (try random.token(length = 2 ** 200)) is Error::InvalidArgument
    "#,
    )
}
