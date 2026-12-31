//! Recovery must keep a surviving alias in its own slot.
use gcsl2_diagnostics::SourceMap;
use gcsl2_syntax::parse;

#[test]
fn import_names_do_not_slide_between_roles() {
    for (item, name, alias) in [
        ("::* as x", None, Some("x")),
        ("build@::* as `π`", None, Some("π")),
        ("a::* as b", Some("a"), Some("b")),
        ("as@a as b", Some("a"), Some("b")),
        ("as", Some("as"), None),
        ("a", Some("a"), None),
    ] {
        let text = format!("import first, {item} from libs");
        let mut sources = SourceMap::new();
        let file = sources.add("input", text.as_str());
        let parsed = parse(file, &text);
        assert_eq!(parsed.syntax().to_string(), text);
        if name.is_none() {
            assert!(!parsed.diagnostics().is_empty(), "{text}");
        }
        let entry = parsed
            .imports()
            .next()
            .unwrap()
            .iter_items()
            .nth(1)
            .unwrap();
        assert_eq!(
            entry.name().and_then(|n| n.text()).as_deref(),
            name,
            "{text}"
        );
        assert_eq!(
            entry.alias().and_then(|n| n.text()).as_deref(),
            alias,
            "{text}"
        );
    }
}
