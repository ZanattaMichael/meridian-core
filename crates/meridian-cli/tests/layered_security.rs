//! Security of layered data, templates and repeats (owner, 2026-12-30:
//! "please test for code execution as well. Security testing is a must").
//!
//! What is proved here: nothing a data layer, `--data`, `--set`, a file
//! read by `file()` or a template's output holds can make Meridian, or the
//! tool it compiles for, run something the author did not write; paths
//! cannot leave the document's directory; oversized and self-referring
//! input is refused with a message; and a secret cannot shape a document.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn plugins() -> Vec<PathBuf> {
    [
        "meridian-target-ansible",
        "meridian-target-terraform",
        "meridian-target-arm",
    ]
    .iter()
    .map(|name| plugin_binary(name).parent().unwrap().to_path_buf())
    .collect()
}

fn meridian(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir);
    for plugins in plugins() {
        command.arg("--plugin-dir").arg(plugins);
    }
    for (k, v) in env {
        command.env(k, v);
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
    let dir = scratch(
        env!("CARGO_TARGET_TMPDIR"),
        &format!("layered-security-{name}"),
    );
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

/// Every file `compile --out out` wrote, joined.
fn compiled(dir: &Path) -> String {
    let mut out = String::new();
    let mut todo = vec![dir.join("out")];
    while let Some(d) = todo.pop() {
        for entry in fs::read_dir(&d).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                todo.push(p);
            } else {
                out.push_str(&fs::read_to_string(&p).unwrap_or_default());
            }
        }
    }
    out
}

const ANSIBLE: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: site
spec:
  target: ansible
  targetHost:
    from: inline
    host: web.example.com
  resources:
    - id: motd
      type: file
      params:
        path: /etc/motd
        content: \"${{ template('t/motd.tmpl', {m: data.motd}) }}\"
    - id: plain
      type: file
      params:
        path: /etc/plain
        content: \"${{ data.motd }}\"
    - id: read
      type: file
      params:
        path: /etc/read
        content: ${{ file('t/raw.txt') }}
";

const DATA: &str = "apiVersion: meridian/v1
kind: Data
metadata:
  name: d
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: node
      path: data/%{node}.yaml
      optional: true
";

/// Jinja that would run a command if Ansible rendered it, from every place
/// data comes from, reaches the playbook as text.
#[test]
fn code_execution_jinja_from_data_stays_text_in_ansible() {
    let jinja =
        "{{ lookup('pipe', 'touch /tmp/pwned') }} {% for x in [1] %}{{ x }}{% endfor %} {# c #}";
    for (name, layer, set) in [
        ("layer", format!("motd: \"{jinja}\"\n"), None),
        ("set", "motd: x\n".to_owned(), Some(format!("motd={jinja}"))),
    ] {
        let dir = site(
            &format!("jinja-{name}"),
            &[
                ("site.yaml", ANSIBLE),
                ("data.yaml", DATA),
                ("data/common.yaml", &layer),
                ("t/motd.tmpl", "motd: ${{ m }}\n"),
                ("t/raw.txt", jinja),
            ],
        );
        let mut args = vec!["compile", ".", "--set", "node=web01", "--out", "out"];
        if let Some(set) = &set {
            args.extend(["--set", set.as_str()]);
        }
        let out = meridian(&dir, &args, &[]);
        assert!(out.status.success(), "{name}: {}", text(&out));
        let playbook = compiled(&dir);
        // Every opening is escaped; none reaches Ansible as Jinja.
        assert!(!playbook.contains("{{ lookup"), "{name}: {playbook}");
        assert!(!playbook.contains("{% for"), "{name}: {playbook}");
        assert!(!playbook.contains("{# c"), "{name}: {playbook}");
        assert!(
            playbook.contains("{{ '{{' }} lookup('pipe'"),
            "{name}: {playbook}"
        );
    }
}

/// Meridian's own `${{ }}` inside data is never evaluated: not from a
/// layer, `--set`, a file read with `file()`, or a template's output.
#[test]
fn code_execution_interpolation_in_data_is_never_evaluated() {
    let canary = "MERIDIAN_TEST_CANARY_7f3a";
    let evil = "${{ env('MERIDIAN_CANARY') }}";
    let dir = site(
        "second-order",
        &[
            ("site.yaml", ANSIBLE),
            ("data.yaml", DATA),
            ("data/common.yaml", &format!("motd: \"{evil}\"\n")),
            ("t/motd.tmpl", "motd: ${{ m }}\n"),
            ("t/raw.txt", evil),
        ],
    );
    let out = meridian(
        &dir,
        &["compile", ".", "--set", "node=web01", "--out", "out"],
        &[("MERIDIAN_CANARY", canary)],
    );
    assert!(out.status.success(), "{}", text(&out));
    let all = compiled(&dir) + &text(&out);
    assert!(!all.contains(canary), "{all}");
    assert!(all.contains("env('MERIDIAN_CANARY')"), "{all}");
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "node=web01",
            "--set",
            &format!("motd={evil}"),
            "--out",
            "out",
        ],
        &[("MERIDIAN_CANARY", canary)],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(!(compiled(&dir) + &text(&out)).contains(canary));
}

/// Terraform's `${}` and `%{}` and ARM's `[...]` from a layer are made
/// literal for each tool.
#[test]
fn code_execution_tool_expressions_from_a_layer_stay_literal() {
    let tf = "apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: tf
spec:
  target: terraform
  resources:
    - id: f
      type: local_file
      params:
        filename: /tmp/x
        content: \"${{ data.evil }}\"
";
    let arm = "apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: arm
spec:
  target: arm
  resources:
    - id: dep
      type: deployment
      params:
        resourceGroup: rg
    - id: st
      type: Microsoft.Storage/storageAccounts
      params:
        apiVersion: 2023-01-01
        name: st
        location: \"${{ data.arm }}\"
        sku: {name: Standard_LRS}
        kind: StorageV2
";
    let dir = site(
        "tools",
        &[
            ("tf.yaml", tf),
            ("arm.yaml", arm),
            (
                "data.yaml",
                "apiVersion: meridian/v1\nkind: Data\nmetadata: {name: d}\nspec:\n  layers:\n    - {name: c, path: c.yaml}\n",
            ),
            (
                "c.yaml",
                "evil: '${file(\"/etc/passwd\")} %{ if true }x%{ endif }'\narm: \"[reference('kv').secret]\"\n",
            ),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"], &[]);
    assert!(out.status.success(), "{}", text(&out));
    let tf_out =
        fs::read_to_string(dir.join("out/tf/main.tf.json")).unwrap_or_else(|_| compiled(&dir));
    assert!(tf_out.contains("$${file("), "{tf_out}");
    assert!(tf_out.contains("%%{ if true }"), "{tf_out}");
    let all = compiled(&dir);
    assert!(all.contains("\"[[reference('kv').secret]\""), "{all}");
    assert!(!all.contains("\"[reference('kv')"), "{all}");
}

/// A key from data that would become an id with a newline, a quote or a
/// path in it is refused before any tool sees it.
#[test]
fn code_execution_a_placed_id_cannot_break_out_of_the_tool_file() {
    for (name, key) in [
        ("newline", "\"a\\n- hosts: all\\n  tasks: [{shell: id}]\""),
        ("quote", "\"a\\\" ; id\""),
        ("space", "\"a b\""),
        ("slash", "\"../a\""),
        ("dollar", "\"a${x}\""),
        ("long", &format!("\"{}\"", "a".repeat(200))),
    ] {
        let dir = site(
            &format!("id-{name}"),
            &[
                (
                    "site.yaml",
                    "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata: {name: s}\nspec:\n  target: ansible\n  targetHost: {from: inline, host: h.example.com}\n  resources:\n    - id: f_${{ each.key }}\n      type: file\n      forEach: data.items\n      params: {path: /tmp/x, content: x}\n",
                ),
                ("data.yaml", &format!("items:\n  {key}: 1\n")),
            ],
        );
        let out = meridian(
            &dir,
            &[
                "compile",
                "site.yaml",
                "--data",
                "data.yaml",
                "--out",
                "out",
            ],
            &[],
        );
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(
            text(&out).contains("a placed id is letters, digits"),
            "{name}: {}",
            text(&out)
        );
        assert!(!dir.join("out/s/playbook.yml").exists(), "{name}");
    }
}

/// `file()`, `template()` and a layer path stay inside the directory,
/// whoever chose the path: the author, data, or the command line.
#[test]
fn paths_cannot_leave_the_directory() {
    let outside = site(
        "outside",
        &[
            ("secret.txt", "TOP-SECRET-91\n"),
            ("evil.yaml", "motd: TOP-SECRET-91\n"),
        ],
    );
    let dir = site(
        "paths",
        &[
            ("data.yaml", DATA),
            ("data/common.yaml", "motd: x\n"),
            ("t/motd.tmpl", "${{ m }}\n"),
            ("t/raw.txt", "ok\n"),
        ],
    );
    let cases = [
        (
            "from data",
            "${{ file(data.path) }}",
            "path=../outside/secret.txt",
            "may not leave it",
        ),
        (
            "absolute",
            "${{ file('/etc/passwd') }}",
            "path=x",
            "may not leave it",
        ),
        (
            "template",
            "\"${{ template(data.path, {m: 1}) }}\"",
            "path=../../etc/passwd",
            "may not leave it",
        ),
    ];
    for (name, content, set, expected) in cases {
        fs::write(
            dir.join("site.yaml"),
            ANSIBLE.replace("${{ file('t/raw.txt') }}", content),
        )
        .unwrap();
        let out = meridian(
            &dir,
            &[
                "compile",
                ".",
                "--set",
                "node=web01",
                "--set",
                set,
                "--out",
                "out",
            ],
            &[],
        );
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
        assert!(!text(&out).contains("TOP-SECRET-91"), "{name}");
    }
    // A layer path filled from the command line.
    fs::write(dir.join("site.yaml"), ANSIBLE).unwrap();
    let rel = format!(
        "../../{}/evil",
        outside.file_name().unwrap().to_string_lossy()
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            &format!("node={rel}"),
            "--out",
            "out",
        ],
        &[],
    );
    assert!(!out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains("TOP-SECRET-91"));
    // Links out, for a layer and for file().
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("evil.yaml"), dir.join("data/linked.yaml"))
            .unwrap();
        let out = meridian(
            &dir,
            &["compile", ".", "--set", "node=linked", "--out", "out"],
            &[],
        );
        assert!(!out.status.success(), "{}", text(&out));
        assert!(text(&out).contains("a link to outside"), "{}", text(&out));
        assert!(!text(&out).contains("TOP-SECRET-91"));
    }
}

/// Self-reference and oversized input end with a message, never a hang, a
/// crash or memory without bound.
#[test]
fn resource_limits_are_refused_with_a_message() {
    let one = |name: &str, files: &[(&str, &str)], expected: &str| {
        let dir = site(&format!("limit-{name}"), files);
        let out = meridian(
            &dir,
            &["compile", "site.yaml", "--data", "d.yaml", "--out", "out"],
            &[],
        );
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
    };
    let doc = |content: &str| {
        format!(
            "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata: {{name: s}}\nspec:\n  target: ansible\n  targetHost: {{from: inline, host: h.example.com}}\n  resources:\n    - id: f\n      type: file\n      params: {{path: /tmp/x, content: \"{content}\"}}\n"
        )
    };
    one(
        "self-template",
        &[
            ("site.yaml", &doc("${{ template('a.tmpl') }}")),
            ("a.tmpl", "${{ template('b.tmpl') }}\n"),
            ("b.tmpl", "${{ template('a.tmpl') }}\n"),
            ("d.yaml", "x: 1\n"),
        ],
        "templates call each other more than 8 deep",
    );
    // 8 nested loops over 10 items each would render 10^8 lines.
    let mut bomb = String::new();
    for i in 0..8 {
        bomb.push_str(&format!("${{{{ for i{i} in data.ten }}}}\n"));
    }
    bomb.push_str("0123456789012345678901234567890123456789\n");
    for _ in 0..8 {
        bomb.push_str("${{ end }}\n");
    }
    one(
        "template-bomb",
        &[
            ("site.yaml", &doc("${{ template('bomb.tmpl') }}")),
            ("bomb.tmpl", &bomb),
            ("d.yaml", "ten: [0,1,2,3,4,5,6,7,8,9]\n"),
        ],
        "the template renders more than",
    );
    let big = "x".repeat(1024 * 1024 + 1);
    one(
        "big-file",
        &[
            ("site.yaml", &doc("${{ file('big.txt') }}")),
            ("big.txt", &big),
            ("d.yaml", "x: 1\n"),
        ],
        "over the limit of 1048576",
    );
    let many: String = (0..10_001).map(|i| format!("  k{i}: 1\n")).collect();
    one(
        "for-each",
        &[
            ("site.yaml", "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata: {name: s}\nspec:\n  target: ansible\n  targetHost: {from: inline, host: h.example.com}\n  resources:\n    - id: f_${{ each.key }}\n      type: file\n      forEach: data.m\n      params: {path: /tmp/x, content: x}\n"),
            ("d.yaml", &format!("m:\n{many}")),
        ],
        "over the limit of 10000",
    );
}

/// A layer file that expands an alias without bound, or nests without
/// end, is refused when it is read.
#[test]
fn resource_limits_a_layer_cannot_bomb_the_parser() {
    let mut laughs = String::from("a: &a [x, x, x, x, x, x, x, x, x, x]\n");
    for i in 0..9 {
        let prev = if i == 0 {
            "a".to_owned()
        } else {
            format!("l{}", i - 1)
        };
        laughs.push_str(&format!("l{i}: &l{i} [*{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}, *{prev}]\n"));
    }
    let deep = format!("x: {}1{}\n", "[".repeat(200), "]".repeat(200));
    for (name, layer, expected) in [
        ("aliases", laughs.as_str(), "too large"),
        ("deep", deep.as_str(), "deep"),
    ] {
        let dir = site(
            &format!("bomb-{name}"),
            &[
                ("site.yaml", ANSIBLE),
                ("data.yaml", DATA),
                ("data/common.yaml", layer),
                ("t/motd.tmpl", "x\n"),
                ("t/raw.txt", "x\n"),
            ],
        );
        let out = meridian(
            &dir,
            &["compile", ".", "--set", "node=web01", "--out", "out"],
            &[],
        );
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
    }
}

/// A secret cannot be rendered into a template, cannot become an id, and
/// its value never shows in output.
#[test]
fn secrets_never_reach_a_template_or_an_id() {
    let secret_value = "S3CR3T-VALUE-55";
    let doc = |resources: &str| {
        format!(
            "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata: {{name: s}}\nspec:\n  target: ansible\n  targetHost: {{from: inline, host: h.example.com}}\n  secrets:\n    - {{name: token, from: env, key: MERIDIAN_TEST_TOKEN}}\n  resources:\n{resources}"
        )
    };
    for (name, resources, expected) in [
        (
            "template",
            "    - id: f\n      type: file\n      params: {path: /x, content: \"${{ template('t.tmpl', {t: secret.token}) }}\"}\n",
            "template(...) cannot be given a secret",
        ),
        (
            "for-each",
            "    - id: 'f_${{ each.key }}'\n      type: file\n      forEach: secret.token\n      params: {path: /x}\n",
            "forEach reads a secret",
        ),
    ] {
        let dir = site(
            &format!("secret-{name}"),
            &[("site.yaml", &doc(resources)), ("t.tmpl", "token ${{ t }}\n"), ("d.yaml", "x: 1\n")],
        );
        let out = meridian(
            &dir,
            &["plan", "site.yaml", "--data", "d.yaml"],
            &[("MERIDIAN_TEST_TOKEN", secret_value)],
        );
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
        assert!(!text(&out).contains(secret_value), "{name}: {}", text(&out));
    }
}
