//! `spec.functions` and `meridian describe` through the command: calls from
//! every place an expression is written, every mistake validate finds, and
//! that a function always ends (issue 448 part 4).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn meridian(dir: &Path, args: &[&str]) -> Output {
    let ansible = plugin_binary("meridian-target-ansible");
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir);
    if args.first() == Some(&"compile") {
        command.arg("--plugin-dir").arg(ansible.parent().unwrap());
    }
    command.output().expect("meridian runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn site(name: &str, body: &str) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("functions-{name}"));
    fs::write(dir.join("web.yaml"), body).unwrap();
    dir
}

fn document(functions: &str, rest: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: web1
  parameters:
    domain:
      type: string
      default: example.com
  functions:
{functions}{rest}"
    )
}

const FUNCTIONS: &str = "    fqdn:
      args: [host]
      result: \"host + '.' + param.domain\"
      description: a host's full name
    port_for:
      args: [name, base]
      result: base + length(name)
    banner:
      result: \"'managed for ' + (data.team ?? 'nobody')\"
    shout:
      args: [text]
      result: upper(fqdn(text))
";

#[test]
fn a_function_is_called_from_every_place_an_expression_is_written() {
    let dir = site(
        "everywhere",
        &document(
            FUNCTIONS,
            "  variables:
    main: \"${{ fqdn('www') }}\"
  conditions:
    big: port_for('shopping', 8000) > 8005
  resources:
    - id: site_${{ each.key }}
      type: file
      forEach: \"{shop: 1, blog: 2, admin: 3}\"
      when: cond.big && port_for(each.key, 8000) < 8005
      params:
        path: /etc/${{ fqdn(each.key) }}
        content: \"${{ var.main }} ${{ port_for(each.key, 8000) }} ${{ banner() }} ${{ shout(each.key) }}\"
",
        ),
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--out",
            "out",
            "--param",
            "domain=corp.net",
            "--set",
            "team=web",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let book = fs::read_to_string(dir.join("out/web/playbook.yml")).unwrap();
    assert!(book.contains("dest: /etc/shop.corp.net"), "{book}");
    assert!(book.contains("dest: /etc/blog.corp.net"), "{book}");
    // admin is 5 letters: 8005 is not below 8005.
    assert!(!book.contains("admin"), "{book}");
    assert!(
        book.contains("www.corp.net 8004 managed for web SHOP.CORP.NET"),
        "{book}"
    );
}

#[test]
fn validate_finds_every_mistake_in_a_function() {
    let dir = site(
        "mistakes",
        &document(
            "    a:
      args: [x]
      result: \"var.y\"
    upper:
      result: \"1\"
    c:
      args: [data, x, x]
      result: nosuch(1)
    d:
      args: [x]
    e:
      args: x
      result: \"1\"
      body: 2
    f:
      result: \"secret.s\"
    g:
      result: \"each.key\"
    9h:
      result: \"1\"
",
            "  resources:
    - id: f
      type: file
      params:
        path: \"/${{ unknown(1) }}\"
        content: \"${{ a(1, 2) }}\"
",
        ),
    );
    let said = text(&meridian(&dir, &["validate", "."]));
    for want in [
        "spec.functions.a.result: a function reads its arguments, data, param and meridian; pass a variable in",
        "spec.functions.upper: upper(...) is a built-in function",
        "spec.functions.c.args[0]: \"data\" cannot name an argument",
        "spec.functions.c.args[2]: the argument \"x\" is named twice",
        "spec.functions.c.result: unknown function \"nosuch\"",
        "spec.functions.d.result: a function needs a result",
        "spec.functions.e.args: must list the arguments' names",
        "spec.functions.e.body: unknown field \"body\"",
        "spec.functions.f.result: a function reads its arguments, data, param and meridian; pass a secret in",
        "spec.functions.g.result: a function reads its arguments, data, param and meridian; pass each.key",
        "spec.functions.9h: a function's name is letters, digits and _",
        "a(...) takes 1 argument, and is given 2",
        "unknown function \"unknown\"",
    ] {
        assert!(said.contains(want), "want {want:?} in:\n{said}");
    }
}

#[test]
fn a_function_that_calls_itself_is_refused_directly_or_through_others() {
    for (name, functions, circle) in [
        ("self", "    a:\n      args: [x]\n      result: a(x)\n", "a -> a"),
        (
            "pair",
            "    a:\n      args: [x]\n      result: b(x)\n    b:\n      args: [x]\n      result: a(x) + 1\n",
            "a -> b -> a",
        ),
        (
            "three",
            "    a:\n      result: b()\n    b:\n      result: c()\n    c:\n      result: \"[a()]\"\n",
            "a -> b -> c -> a",
        ),
    ] {
        let dir = site(
            &format!("circle-{name}"),
            &document(
                functions,
                "  resources:\n    - id: f\n      type: file\n      params: {path: /x, content: x}\n",
            ),
        );
        let said = text(&meridian(&dir, &["validate", "."]));
        assert!(said.contains("calls itself"), "{name}: {said}");
        assert!(said.contains(circle), "{name}: want {circle:?} in {said}");
    }
}

/// Functions that each call the next twice double the work at every level:
/// 2^30 calls. One evaluation stops at a budget, with a message, quickly.
#[test]
fn functions_that_double_the_work_at_every_level_stop_quickly() {
    let mut functions = String::from("    f0:\n      args: [x]\n      result: x\n");
    for i in 1..=30 {
        functions.push_str(&format!(
            "    f{i}:\n      args: [x]\n      result: f{p}(x) + f{p}(x)\n",
            p = i - 1
        ));
    }
    let dir = site(
        "bomb",
        &document(
            &functions,
            "  resources:\n    - id: f\n      type: file\n      params:\n        path: /x\n        content: \"${{ f30(1) }}\"\n",
        ),
    );
    let started = Instant::now();
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "it took {:?}",
        started.elapsed()
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains("called more than 100000 times"),
        "{}",
        text(&out)
    );
}

/// What a function is given is data: its result is placed like any value,
/// literal for the tool.
#[test]
fn what_a_function_gives_from_data_never_runs() {
    let dir = site(
        "no-execution",
        &document(
            "    wrap:\n      args: [x]\n      result: \"'<' + x + '>'\"\n",
            "  resources:\n    - id: f\n      type: file\n      params:\n        path: /x\n        content: \"${{ wrap(data.note) }}\"\n",
        ),
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--out",
            "out",
            "--set",
            "note={{ lookup('pipe','id') }} ${{ env('HOME') }}",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let book = fs::read_to_string(dir.join("out/web/playbook.yml")).unwrap();
    // The playbook holds the Jinja opening as an expression that renders
    // the text, and Meridian's own `${{` from data was never evaluated.
    assert!(
        book.contains("content: <{{ '{{' }} lookup('pipe','id') }} ${{ '{{' }} env('HOME') }}>"),
        "{book}"
    );
}

#[test]
fn describe_shows_what_a_document_asks_for_and_declares() {
    let dir = site(
        "describe",
        &document(
            FUNCTIONS,
            "  variables:
    main: x
  conditions:
    big: \"true\"
  secrets:
    - name: db
      from: env
      key: DB_PASSWORD
  resources:
    - id: f
      type: file
      params: {path: /x, content: x}
",
        )
        .replace(
            "  parameters:\n",
            "  parameters:
    environment:
      type: string
      enum: [dev, prod]
      description: which environment this is
    replicas:
      type: integer
      default: 2
      min: 1
      max: 20
    admin:
      type: string
      sensitive: true
    old:
      type: string
      default: x
      deprecated: use new
",
        ),
    );
    let out = meridian(&dir, &["describe", "."]);
    assert!(out.status.success(), "{}", text(&out));
    let said = text(&out);
    for want in [
        "web (ResourceSet, target ansible)",
        "    environment    string   required; one of \"dev\", \"prod\"; --param environment=..., MERIDIAN_PARAM_ENVIRONMENT",
        "        which environment this is",
        "    replicas       integer  default 2; 1 to 20;",
        "    admin          string   sensitive;",
        "    old            string   default \"x\"; deprecated: use new;",
        "    domain         string   default \"example.com\";",
        "  functions     banner(), fqdn(host), port_for(name, base), shout(text)",
        "  variables     main",
        "  conditions    big",
        "  secrets       db (env)",
    ] {
        assert!(said.contains(want), "want {want:?} in:\n{said}");
    }
    // Nothing is fetched: the secret's variable is not read.
    assert!(!said.contains("DB_PASSWORD"), "{said}");
}
