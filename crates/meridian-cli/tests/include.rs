//! `include` through the command: resources a function builds are placed
//! in a document or a composite, checked like written ones, and what they
//! hold is only data to the tool (issue 448 part 5).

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
        .env("MERIDIAN_INCLUDE_TOKEN", "s3cr3t-include-value")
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

fn site(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("include-{name}"));
    for (file, body) in files {
        fs::write(dir.join(file), body).unwrap();
    }
    dir
}

fn book(dir: &Path) -> String {
    fs::read_to_string(dir.join("out/web/playbook.yml")).unwrap()
}

fn tasks(dir: &Path) -> Vec<String> {
    book(dir)
        .lines()
        .filter_map(|l| l.strip_prefix("    - name: "))
        .map(str::to_owned)
        .collect()
}

/// A document with `functions`, and resources after them.
fn document(functions: &str, resources: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost: {{from: inline, host: web1}}
  functions:
{functions}  resources:
{resources}"
    )
}

const PORTS: &str = "    port_files:
      args: [ports]
      result: >-
        map(ports, 'p', {
          id: format('port_%d', p),
          type: 'file',
          params: {path: format('/etc/ports/%d', p), content: 'open'},
          dependsOn: ['dir']
        })
";

const DIR: &str = "    - id: dir
      type: file
      state: directory
      params: {path: /etc/ports}
";

const DATA: &str = "ports: [22, 443]\n";

#[test]
fn a_function_builds_resources_that_are_placed_where_the_include_is() {
    let dir = site(
        "builds",
        &[
            ("data.yaml", DATA),
            (
                "web.yaml",
                &document(
                    PORTS,
                    &format!(
                        "{DIR}    - include: port_files(data.ports)
    - id: done
      type: file
      params: {{path: /etc/ports/done, content: ok}}
      dependsOn: [{{resource: port_443}}]
"
                    ),
                ),
            ),
        ],
    );
    let out = meridian(
        &dir,
        &["compile", "web.yaml", "--data", "data.yaml", "--out", "out"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(tasks(&dir), ["dir", "port_22", "port_443", "done"]);
    assert!(
        book(&dir).contains("dest: /etc/ports/443"),
        "{}",
        book(&dir)
    );
}

/// The owner's both ways: the list in the document itself, or from layered
/// data, gives the same resources.
#[test]
fn an_include_works_from_one_file_and_from_data() {
    let inline = site(
        "inline",
        &[(
            "web.yaml",
            &document(
                PORTS,
                &format!("{DIR}    - include: port_files([22, 443])\n"),
            ),
        )],
    );
    let out = meridian(&inline, &["compile", "web.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    let layered = site(
        "layered",
        &[
            ("data.yaml", DATA),
            (
                "web.yaml",
                &document(
                    PORTS,
                    &format!("{DIR}    - include: port_files(data.ports)\n"),
                ),
            ),
        ],
    );
    let out = meridian(
        &layered,
        &["compile", "web.yaml", "--data", "data.yaml", "--out", "out"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(book(&inline), book(&layered));
}

#[test]
fn an_include_in_a_composite_is_named_after_the_instance() {
    let comp = "apiVersion: meridian/v1
kind: Composite
metadata:
  name: firewall
spec:
  parameters:
    ports: {type: list}
  functions:
    rules:
      args: [ports]
      result: \"map(ports, 'p', {id: format('allow_%d', p), type: 'file', params: {path: format('/etc/fw/%d', p), content: 'allow'}})\"
  resources:
    - include: rules(param.ports)
";
    let dir = site(
        "composite",
        &[
            ("fw.yaml", comp),
            (
                "web.yaml",
                &document(
                    "",
                    "    - id: edge\n      composite: firewall\n      with: {ports: [80, 443]}\n",
                ),
            ),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(tasks(&dir), ["edge_allow_80", "edge_allow_443"]);
}

/// Text in what an include gives is data: never an interpolation Meridian
/// decides, a reference, or an expression of the tool's own.
#[test]
fn what_an_include_gives_never_runs() {
    let dir = site(
        "no-execution",
        &[
            (
                "data.yaml",
                "items:\n  - id: evil\n    type: file\n    params:\n      path: /tmp/evil\n      content: \"x{{ lookup('pipe','id') }}${{ env('MERIDIAN_INCLUDE_TOKEN') }}${dir.path}{% raw %}\"\n",
            ),
            (
                "web.yaml",
                &document("    same:\n      args: [x]\n      result: x\n", &format!("{DIR}    - include: same(data.items)\n")),
            ),
        ],
    );
    let out = meridian(
        &dir,
        &["compile", "web.yaml", "--data", "data.yaml", "--out", "out"],
    );
    assert!(out.status.success(), "{}", text(&out));
    let book = book(&dir);
    assert!(!book.contains("s3cr3t-include-value"), "{book}");
    assert!(
        book.contains(
            "x{{ '{{' }} lookup('pipe','id') }}${{ '{{' }} env('MERIDIAN_INCLUDE_TOKEN') }}"
        ),
        "{book}"
    );
    // `${dir.path}` stayed text: it was not replaced by the path.
    assert!(!book.contains("content: x/etc/ports"), "{book}");
}

/// An included resource may only hold values: fields that are expressions
/// or the tool's own code are refused, wherever the list came from.
#[test]
fn an_included_resource_cannot_carry_expressions_or_tool_code() {
    for (field, value) in [
        ("when", "\"true\""),
        ("forEach", "\"[1]\""),
        ("runtimeWhen", "\"ansible_facts.os_family == 'Debian'\""),
        ("adopt", "x"),
        ("composite", "x"),
    ] {
        let dir = site(
            &format!("field-{field}"),
            &[
                (
                    "data.yaml",
                    &format!("items:\n  - id: a\n    type: file\n    {field}: {value}\n"),
                ),
                (
                    "web.yaml",
                    &document(
                        "    same:\n      args: [x]\n      result: x\n",
                        "    - include: same(data.items)\n",
                    ),
                ),
            ],
        );
        let out = meridian(
            &dir,
            &["compile", "web.yaml", "--data", "data.yaml", "--out", "out"],
        );
        assert!(!out.status.success(), "{field}: {}", text(&out));
        assert!(
            text(&out).contains(&format!("an included resource has no field {field:?}")),
            "{}",
            text(&out)
        );
    }
}

#[test]
fn validate_and_compile_find_every_mistake_with_include() {
    let cases: [(&str, &str, &str, &str); 8] = [
        (
            "other-field",
            "",
            "    - include: \"[]\"\n      id: x\n",
            "an include entry has no other field; the resources it gives carry their own. Remove: id",
        ),
        (
            "unknown-function",
            "",
            "    - include: nope(1)\n",
            "nope",
        ),
        (
            "reads-secret",
            "",
            "    - include: \"[{id: 'a', type: 'file', params: {content: secret.t}}]\"\n",
            "include reads a secret",
        ),
        (
            "not-a-list",
            "",
            "    - include: \"'text'\"\n",
            "include gives a list of resources, not",
        ),
        (
            "no-type",
            "",
            "    - include: \"[{id: 'a'}]\"\n",
            "resource \"a\" needs a type",
        ),
        (
            "bad-id",
            "",
            "    - include: \"[{id: 'a b; rm -rf /', type: 'file'}]\"\n",
            "include gives the id \"a b; rm -rf /\"",
        ),
        (
            "duplicate",
            "",
            "    - id: a\n      type: file\n    - include: \"[{id: 'a', type: 'file'}]\"\n",
            "include gives the id \"a\", which another resource has",
        ),
        (
            "unknown-edge",
            "",
            "    - include: \"[{id: 'a', type: 'file', dependsOn: ['ghost']}]\"\n",
            "ghost",
        ),
    ];
    for (name, functions, resources, want) in cases {
        let mut doc = document(functions, resources);
        if name == "reads-secret" {
            doc = doc.replace(
                "  functions:\n",
                "  secrets:\n    - name: t\n      from: env\n      key: MERIDIAN_INCLUDE_TOKEN\n  functions:\n",
            );
        }
        let doc = doc.replace("  functions:\n  resources:", "  resources:");
        let dir = site(name, &[("web.yaml", &doc)]);
        let checked = meridian(&dir, &["validate", "web.yaml"]);
        let compiled = meridian(&dir, &["compile", "web.yaml", "--out", "out"]);
        assert!(!compiled.status.success(), "{name}: {}", text(&compiled));
        let all = format!("{}{}", text(&checked), text(&compiled));
        assert!(all.contains(want), "{name}: {all}");
        assert!(!all.contains("s3cr3t-include-value"), "{name}: {all}");
    }
}

#[test]
fn an_include_stops_at_a_limit() {
    let dir = site(
        "bomb",
        &[(
            "web.yaml",
            &document(
                "",
                "    - include: \"map(concat(range(10000), range(10000, 20000)), 'n', {id: format('r%d', n), type: 'file'})\"\n",
            ),
        )],
    );
    let started = Instant::now();
    let out = meridian(&dir, &["compile", "web.yaml", "--out", "out"]);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "took {:?}",
        started.elapsed()
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains("include gives 20000 resources, over the limit of 10000"),
        "{}",
        text(&out)
    );
}
