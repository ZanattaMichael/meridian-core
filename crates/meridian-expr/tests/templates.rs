//! Template rendering: blocks, nesting, names and refusals (decision 0098).

use std::path::PathBuf;

use meridian_expr::{Expr, Scope};
use meridian_value::Value;

fn dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("expr-templates-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (path, body) in files {
        std::fs::write(dir.join(path), body).unwrap();
    }
    dir
}

fn render(name: &str, tmpl: &str, vars: &str) -> Result<String, String> {
    let d = dir(name, &[("t.tmpl", tmpl)]);
    let scope = Scope::new()
        .with(
            "data",
            Value::Map([("env".to_owned(), Value::String("prod".into()))].into()),
        )
        .with_files(&d);
    match Expr::parse(&format!("template('t.tmpl', {vars})"))?.eval(&scope)? {
        Value::String(s) => Ok(s),
        other => Err(format!("not text: {other:?}")),
    }
}

#[test]
fn blocks_nest_and_leave_no_lines_behind() {
    let t = "a\n${{ for x in xs }}\n${{ if x > 1 }}\nbig ${{ x }}\n${{ else }}\nsmall ${{ x }}\n${{ end }}\n${{ end }}\nz";
    assert_eq!(
        render("nest", t, "{xs: [1, 2, 3]}").unwrap(),
        "a\nsmall 1\nbig 2\nbig 3\nz"
    );
}

#[test]
fn a_template_reads_its_vars_and_the_documents_names() {
    let t = "${{ data.env }}-${{ name }}\n${{ if data.env == 'prod' }}\nlive\n${{ end }}\n";
    assert_eq!(
        render("names", t, "{name: 'web'}").unwrap(),
        "prod-web\nlive\n"
    );
}

#[test]
fn loops_over_a_mapping_give_key_and_value_in_key_order() {
    let t = "${{ for e in m }}\n${{ e.key }}=${{ toJson(e.value) }}\n${{ end }}\n";
    assert_eq!(
        render("map", t, "{m: {b: [1], a: {x: 1}}}").unwrap(),
        "a={\"x\":1}\nb=[1]\n"
    );
}

#[test]
fn an_escaped_opening_and_a_tools_own_syntax_pass_through() {
    let t = "$${{ not placed }} {{ jinja }} %{ hiera } ${ref.x}\n";
    // The escape is kept for the placing that follows, which reads it as a
    // literal opening; nothing is evaluated.
    assert_eq!(
        render("escape", t, "{}").unwrap(),
        "$${{ not placed }} {{ jinja }} %{ hiera } ${ref.x}\n"
    );
}

#[test]
fn a_tag_inside_a_line_is_an_expression_not_a_block() {
    let e = render("inline", "x ${{ for y in z }} y\n", "{}").unwrap_err();
    assert!(e.contains("t.tmpl:1"), "{e}");
}

#[test]
fn mistakes_in_blocks_name_the_line() {
    for (name, t, want) in [
        ("end", "a\n${{ end }}\n", "t.tmpl:2: end with no block open"),
        (
            "else",
            "${{ else }}\n",
            "t.tmpl:1: else outside an if block",
        ),
        (
            "two-else",
            "${{ if true }}\n${{ else }}\n${{ else }}\n${{ end }}\n",
            "t.tmpl:3: else outside an if block, or a second else",
        ),
        (
            "open",
            "${{ for x in [1] }}\nx\n",
            "t.tmpl:1: this block has no end",
        ),
        (
            "name",
            "${{ for 1x in [1] }}\n${{ end }}\n",
            "is not a usable name",
        ),
        (
            "list-line",
            "${{ [1, 2] }}\n",
            "cannot be placed inside text",
        ),
        ("unknown", "${{ nothing }}\n", "t.tmpl:1"),
        ("not-bool", "${{ if 'yes' }}\n${{ end }}\n", "t.tmpl:1"),
    ] {
        let e = render(&format!("bad-{name}"), t, "{}").unwrap_err();
        assert!(e.contains(want), "{name}: {e}");
    }
}

#[test]
fn a_template_may_call_another_beside_it() {
    let d = dir(
        "call",
        &[
            ("a.tmpl", "A ${{ template('b.tmpl', {n: n + 1}) }}"),
            ("b.tmpl", "B${{ n }}"),
        ],
    );
    let scope = Scope::new().with_files(&d);
    let got = Expr::parse("template('a.tmpl', {n: 1})")
        .unwrap()
        .eval(&scope)
        .unwrap();
    assert_eq!(got, Value::String("A B2".into()));
}
