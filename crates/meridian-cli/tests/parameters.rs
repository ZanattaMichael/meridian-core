//! `spec.parameters` through the command: where values come from and which
//! wins, every check, defaults and rules, and what a value given from
//! outside can and cannot do (issue 448 part 4; owner, 2026-12-30:
//! "Conditions, variables (parameters) or any other items need also to be
//! tested. Also please test for code execution as well").

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn run(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let ansible = plugin_binary("meridian-target-ansible");
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .arg("--plugin-dir")
        .arg(ansible.parent().unwrap())
        .current_dir(dir);
    // Nothing from the machine running the tests.
    for (key, _) in std::env::vars() {
        if key.starts_with("MERIDIAN_PARAM_") {
            command.env_remove(key);
        }
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("meridian runs")
}

fn compile(dir: &Path, extra: &[&str], env: &[(&str, &str)]) -> Output {
    let mut args = vec!["compile", ".", "--out", "out"];
    args.extend_from_slice(extra);
    run(dir, &args, env)
}

fn validate(dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(["validate", "."])
        .current_dir(dir)
        .output()
        .expect("meridian runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn site(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("parameters-{name}"));
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

fn playbook(dir: &Path) -> String {
    fs::read_to_string(dir.join("out/web/playbook.yml")).unwrap_or_default()
}

/// A document whose `parameters:` block is `params`, with one file whose
/// content is `content`.
fn document(params: &str, content: &str) -> String {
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
{params}  resources:
    - id: motd
      type: file
      params:
        path: /etc/motd
        content: {content:?}
"
    )
}

fn content(dir: &Path) -> String {
    let book = playbook(dir);
    book.lines()
        .find_map(|l| l.trim().strip_prefix("content: "))
        .map(|c| c.trim_matches('\'').to_owned())
        .unwrap_or_else(|| panic!("no content in:\n{book}"))
}

const ENV: &str = "    environment:
      type: string
      enum: [dev, staging, prod]
    replicas:
      type: integer
      default: 2
      min: 1
      max: 20
";

#[test]
fn each_source_wins_over_the_ones_before_it() {
    let dir = site(
        "sources",
        &[
            (
                "web.yaml",
                &document(ENV, "${{ param.environment }} ${{ param.replicas }}"),
            ),
            ("one.yaml", "environment: dev\nreplicas: 3\n"),
            ("two.yaml", "replicas: 4\n"),
        ],
    );
    // The default alone.
    let out = compile(&dir, &["--param", "environment=dev"], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "dev 2");
    // Files in order, the later winning.
    let out = compile(
        &dir,
        &["--param-file", "one.yaml", "--param-file", "two.yaml"],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "dev 4");
    // The environment over the files.
    let out = compile(
        &dir,
        &["--param-file", "one.yaml"],
        &[
            ("MERIDIAN_PARAM_REPLICAS", "5"),
            ("MERIDIAN_PARAM_ENVIRONMENT", "staging"),
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "staging 5");
    // --param over everything.
    let out = compile(
        &dir,
        &["--param-file", "one.yaml", "--param", "replicas=6"],
        &[("MERIDIAN_PARAM_REPLICAS", "5")],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "dev 6");
}

#[test]
fn every_check_refuses_with_what_gave_the_value() {
    let params = "    word:
      type: string
      pattern: '^[a-z]+$'
      minLength: 2
      maxLength: 5
    count:
      type: integer
      min: 1
      max: 3
    ratio:
      type: number
      max: 1
    flag:
      type: bool
    tags:
      type: list
      items: {type: string, enum: [a, b]}
      minLength: 1
    db:
      type: map
      properties:
        host: {type: string}
        port: {type: integer, default: 5432}
      required: [host]
    colour:
      type: string
      enum: [red, green]
";
    let ok = [
        "word=abc",
        "count=2",
        "ratio=0.5",
        "flag=true",
        "tags=[a, b]",
        "db={host: h}",
        "colour=red",
    ];
    let dir = site(
        "checks",
        &[(
            "web.yaml",
            &document(
                params,
                "${{ param.word }} ${{ param.db.port }} ${{ param.flag }}",
            ),
        )],
    );
    let with = |change: (&str, &str)| -> Output {
        let mut args = Vec::new();
        for given in ok {
            let name = given.split('=').next().unwrap();
            args.push("--param".to_owned());
            if name == change.0 {
                args.push(format!("{name}={}", change.1));
            } else {
                args.push(given.to_owned());
            }
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        compile(&dir, &args, &[])
    };
    let out = with(("none", ""));
    assert!(out.status.success(), "{}", text(&out));
    // A map's property default is filled in.
    assert_eq!(content(&dir), "abc 5432 true");
    for (change, want) in [
        (("word", "ABC"), "does not match the pattern"),
        (("word", "a"), "fewer than the minimum, 2"),
        (("word", "abcdef"), "more than the maximum, 5"),
        (("count", "4"), "more than the maximum, 3"),
        (("count", "0"), "less than the minimum, 1"),
        (("count", "two"), "\"two\" is not a whole number"),
        (("count", "1.5"), "is not a whole number"),
        (("ratio", "2"), "more than the maximum, 1"),
        (("ratio", "inf"), "is not a number"),
        (("flag", "yes"), "is not true or false"),
        (("tags", "[]"), "fewer than the minimum, 1"),
        (("tags", "[a, c]"), "spec.parameters.tags[1]"),
        (("tags", "a"), "is a string, and must be of type list"),
        (("db", "{port: 1}"), "the key \"host\" is required"),
        (("db", "{host: h, port: x}"), "spec.parameters.db.port"),
        (("db", "{host: h, other: 1}"), "is not a key of this map"),
        (
            ("colour", "blue"),
            "is not one of the values allowed: \"red\", \"green\"",
        ),
    ] {
        let out = with(change);
        let said = text(&out);
        assert!(!out.status.success(), "{change:?} was accepted");
        assert!(said.contains(want), "{change:?}: want {want:?} in:\n{said}");
        assert!(said.contains("given by --param"), "{change:?}: {said}");
    }
}

#[test]
fn every_problem_is_reported_at_once() {
    let dir = site("all-at-once", &[("web.yaml", &document(ENV, "x"))]);
    let out = compile(&dir, &["--param", "replicas=40"], &[]);
    let said = text(&out);
    assert!(!out.status.success());
    assert!(said.contains("2 problems"), "{said}");
    assert!(
        said.contains("spec.parameters.environment: required"),
        "{said}"
    );
    assert!(said.contains("40 is more than the maximum, 20"), "{said}");
}

#[test]
fn a_default_reads_other_parameters_and_data_and_rules_check_them_together() {
    let params = "    environment:
      type: string
    rollout:
      type: string
      default: \"${{ param.environment == 'prod' ? 'rolling' : 'all' }}\"
      validate:
        - rule: \"param.rollout != 'all' || param.environment != 'prod'\"
          message: production is never rolled out all at once
    region:
      type: string
      default: \"${{ data.region ?? 'eu-west-1' }}\"
";
    let dir = site(
        "defaults",
        &[(
            "web.yaml",
            &document(params, "${{ param.rollout }} ${{ param.region }}"),
        )],
    );
    let out = compile(&dir, &["--param", "environment=prod"], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "rolling eu-west-1");
    let out = compile(
        &dir,
        &["--param", "environment=dev", "--set", "region=us-east-2"],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "all us-east-2");
    let out = compile(
        &dir,
        &["--param", "environment=prod", "--param", "rollout=all"],
        &[],
    );
    assert!(
        text(&out).contains("production is never rolled out all at once"),
        "{}",
        text(&out)
    );
}

#[test]
fn defaults_that_read_each_other_in_a_circle_are_refused() {
    let params = "    a:
      type: string
      default: \"${{ param.b }}\"
    b:
      type: string
      default: \"${{ param.a }}\"
";
    let dir = site(
        "circle",
        &[("web.yaml", &document(params, "${{ param.a }}"))],
    );
    let out = compile(&dir, &[], &[]);
    assert!(
        text(&out).contains("read each other in a circle"),
        "{}",
        text(&out)
    );
    // Given one, the other follows.
    let out = compile(&dir, &["--param", "a=x"], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "x");
}

#[test]
fn a_name_no_document_declares_is_refused_from_every_source() {
    let dir = site(
        "unknown",
        &[
            ("web.yaml", &document(ENV, "x")),
            ("p.yaml", "environmnet: dev\n"),
        ],
    );
    for (args, env, want) in [
        (
            vec!["--param", "replica=3"],
            vec![],
            "--param gives \"replica\"",
        ),
        (
            vec!["--param-file", "p.yaml"],
            vec![],
            "gives \"environmnet\"",
        ),
        (
            vec!["--param", "environment=dev"],
            vec![("MERIDIAN_PARAM_REPLICA", "3")],
            "MERIDIAN_PARAM_REPLICA gives \"REPLICA\"",
        ),
        // A name is matched exactly; only the environment is in capitals.
        (
            vec!["--param", "Environment=dev"],
            vec![],
            "--param gives \"Environment\"",
        ),
    ] {
        let out = compile(&dir, &args, &env);
        let said = text(&out);
        assert!(!out.status.success(), "{args:?} was accepted");
        assert!(said.contains(want), "{args:?}: want {want:?} in:\n{said}");
        assert!(
            said.contains("the documents declare: environment, replicas"),
            "{said}"
        );
    }
}

#[test]
fn a_final_parameter_cannot_be_given_and_a_deprecated_one_warns() {
    let params = "    region:
      type: string
      default: eu-west-1
      final: true
    size:
      type: string
      default: small
      deprecated: use the tier parameter
";
    let dir = site(
        "final",
        &[("web.yaml", &document(params, "${{ param.region }}"))],
    );
    let out = compile(&dir, &["--param", "region=us-east-1"], &[]);
    assert!(text(&out).contains("is final"), "{}", text(&out));
    let out = compile(&dir, &["--param", "size=large"], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out)
            .contains("warning: the parameter \"size\" is deprecated: use the tier parameter"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_sensitive_parameter_is_never_taken_from_the_command_line_a_file_or_the_environment() {
    let params = "    admin_password:
      type: string
      sensitive: true
";
    let dir = site(
        "sensitive",
        &[
            ("web.yaml", &document(params, "x")),
            ("p.yaml", "admin_password: hunter2\n"),
        ],
    );
    for (args, env) in [
        (vec!["--param", "admin_password=hunter2"], vec![]),
        (vec!["--param-file", "p.yaml"], vec![]),
        (vec![], vec![("MERIDIAN_PARAM_ADMIN_PASSWORD", "hunter2")]),
    ] {
        let out = compile(&dir, &args, &env);
        let said = text(&out);
        assert!(!out.status.success(), "{args:?}");
        assert!(said.contains("is sensitive"), "{said}");
        assert!(!said.contains("hunter2"), "the value was shown: {said}");
    }
    // Nor can a document write one down.
    let dir = site(
        "sensitive-default",
        &[(
            "web.yaml",
            &document(
                "    pw:\n      type: string\n      sensitive: true\n      default: x\n",
                "x",
            ),
        )],
    );
    let out = validate(&dir);
    assert!(
        text(&out).contains("a sensitive parameter has no default"),
        "{}",
        text(&out)
    );
}

#[test]
fn validate_finds_every_mistake_in_the_declarations() {
    let params = "    a:
      type: strng
    b:
      type: integer
      pattern: x
    c:
      type: string
      min: 1
    d:
      type: list
      items: {type: string, validate: []}
    e:
      type: map
      properties: {x: {type: string}}
      required: [y]
    f:
      type: string
      pattern: '('
    g:
      type: integer
      default: text
    h:
      typo: 1
      type: string
    i: string
    j:
      type: string
      final: true
    9k:
      type: string
";
    let dir = site("declarations", &[("web.yaml", &document(params, "x"))]);
    let said = text(&validate(&dir));
    for want in [
        "spec.parameters.a.type: unknown type \"strng\"",
        "spec.parameters.b.pattern: a pattern is for a string",
        "spec.parameters.c.min: min and max are for an integer or a number",
        "spec.parameters.d.items.validate: \"validate\" is set on the parameter itself",
        "spec.parameters.e.required: \"y\" is not one of the map's properties",
        "spec.parameters.f.pattern: is not a pattern",
        "spec.parameters.g.default: \"text\" is a string, and must be of type integer",
        "spec.parameters.h.typo: unknown field \"typo\"",
        "spec.parameters.i: a parameter is a mapping of its settings",
        "spec.parameters.j.final: final fixes the parameter to its default, and it has none",
        "spec.parameters.9k: a parameter's name is letters, digits and _",
    ] {
        assert!(said.contains(want), "want {want:?} in:\n{said}");
    }
}

#[test]
fn validate_finds_a_parameter_read_but_not_declared_and_reads_a_default_may_not_make() {
    let dir = site(
        "reads",
        &[(
            "web.yaml",
            &document(
                "    a:\n      type: string\n      default: \"${{ var.x }}\"\n    b:\n      type: string\n      default: \"${{ secret.s }}\"\n",
                "${{ param.nosuch }}",
            ),
        )],
    );
    let said = text(&validate(&dir));
    assert!(
        said.contains("param.nosuch is not declared (spec.parameters declares: a, b)"),
        "{said}"
    );
    assert!(said.contains("worked out before any variable"), "{said}");
    assert!(said.contains("a secret never is"), "{said}");
}

/// What a value given from outside holds is text for the tool and for
/// Meridian: it never becomes Jinja on the control machine, nor a Meridian
/// expression, however it is given.
#[test]
fn a_value_given_from_outside_never_runs() {
    let params = "    note:\n      type: string\n";
    let dir = site(
        "no-execution",
        &[
            ("web.yaml", &document(params, "${{ param.note }}")),
            (
                "p.yaml",
                "note: \"{{ lookup('pipe', 'id') }} ${{ env('MERIDIAN_CANARY') }}\"\n",
            ),
        ],
    );
    let payload = "{{ lookup('pipe', 'id') }} {% raw %} ${{ env('MERIDIAN_CANARY') }}";
    let canary = [("MERIDIAN_CANARY", "zzq-canary")];
    for (args, env) in [
        (
            vec!["--param".to_owned(), format!("note={payload}")],
            vec![],
        ),
        (vec!["--param-file".to_owned(), "p.yaml".to_owned()], vec![]),
        (vec![], vec![("MERIDIAN_PARAM_NOTE", payload)]),
    ] {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut env = env;
        env.extend_from_slice(&canary);
        let out = compile(&dir, &args, &env);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        let book = playbook(&dir);
        assert!(!book.contains("zzq-canary"), "{args:?}: evaluated:\n{book}");
        // YAML doubles the quotes of `{{ '{{' }}`, which renders the text `{{`.
        assert!(
            book.contains("{{ ''{{'' }} lookup"),
            "{args:?}: Jinja is live:\n{book}"
        );
        assert!(!book.contains("content: {{ lookup"), "{book}");
    }
    // A name that tries to reach into Meridian's own data is refused.
    for bad in ["run.id=x", "a.b=1", "x-y=1", "=1"] {
        let out = compile(&dir, &["--param", bad], &[]);
        assert!(!out.status.success(), "{bad} was accepted");
        assert!(
            text(&out).contains("cannot name a parameter") || text(&out).contains("NAME=VALUE")
        );
    }
    // And --set cannot write the values in Meridian's own key.
    let out = compile(&dir, &["--set", "meridian.param.note=x"], &[]);
    assert!(text(&out).contains("is Meridian's own"), "{}", text(&out));
}

/// Parameters, layered data, conditions, variables and repeats in one
/// document, compiled from one file and from a repository: the same result.
#[test]
fn parameters_work_with_layered_data_repeats_and_conditions_both_ways() {
    let body = |data: &str| {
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
    environment:
      type: string
      enum: [dev, prod]
    sites:
      type: list
      items: {{type: string, pattern: '^[a-z]+$'}}
      default: [shop]
  variables:
    root: /srv/${{{{ param.environment }}}}
  conditions:
    is_prod: param.environment == 'prod'
  resources:
    - id: site_${{{{ each.value }}}}
      type: file
      forEach: param.sites
      when: cond.is_prod || each.value != 'admin'
      params:
        path: ${{{{ var.root }}}}/${{{{ each.value }}}}
        content: ${{{{ data.banner }}}}
{data}"
        )
    };
    let single = body(
        "---
apiVersion: meridian/v1
kind: Data
metadata:
  name: layers
spec:
  layers:
    - name: common
      values: {banner: hello}
",
    );
    let one = site("both-one", &[("web.yaml", &single)]);
    let repo = site(
        "both-repo",
        &[
            ("web.yaml", &body("")),
            (
                "data.yaml",
                "apiVersion: meridian/v1\nkind: Data\nmetadata:\n  name: layers\nspec:\n  layers:\n    - name: common\n      path: common.yaml\n",
            ),
            ("common.yaml", "banner: hello\n"),
        ],
    );
    for (env, want_admin) in [("prod", true), ("dev", false)] {
        let given = format!("environment={env}");
        let args = ["--param", given.as_str(), "--param", "sites=[shop, admin]"];
        let a = compile(&one, &args, &[]);
        let b = compile(&repo, &args, &[]);
        assert!(a.status.success(), "{}", text(&a));
        assert!(b.status.success(), "{}", text(&b));
        let book = playbook(&one);
        assert_eq!(book, playbook(&repo), "one file and a repository differ");
        assert!(book.contains(&format!("/srv/{env}/shop")), "{book}");
        assert_eq!(book.contains("admin"), want_admin, "{book}");
        assert!(book.contains("hello"), "{book}");
    }
}

/// A parameter nothing gives is looked up in the data under the document's
/// name, `data.web.<name>`, before its default (decision 0107): from layers
/// in a repository and from `values` in one file alike.
#[test]
fn a_parameter_is_looked_up_in_the_data_under_the_documents_name() {
    let web = document(ENV, "${{ param.environment }} ${{ param.replicas }}");
    let layered = |values: &str| {
        format!(
            "apiVersion: meridian/v1\nkind: Data\nmetadata:\n  name: layers\nspec:\n  layers:\n    \
             - name: common\n      path: common.yaml\n    - name: here\n      values: {values}\n  merge:\n    default: deep\n"
        )
    };
    let repo = site(
        "lookup-repo",
        &[
            ("web.yaml", &web),
            ("data.yaml", &layered("{web: {replicas: 7}}")),
            (
                "common.yaml",
                "web:\n  environment: prod\n  replicas: 3\n  other: kept\n",
            ),
        ],
    );
    // Layers merge first; the nearest layer's value is the one looked up.
    let out = compile(&repo, &[], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&repo), "prod 7");
    // Anything given wins over the data.
    let out = compile(
        &repo,
        &["--param", "replicas=9"],
        &[("MERIDIAN_PARAM_ENVIRONMENT", "dev")],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&repo), "dev 9");
    // --set reaches the same key, as data does.
    let out = compile(&repo, &["--set", "web.replicas=11"], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&repo), "prod 11");

    // One file: the document and a Data document with values.
    let one = site(
        "lookup-one",
        &[(
            "web.yaml",
            &format!(
                "{web}---\n{}",
                layered("{web: {environment: staging}}")
                    .replace("    - name: common\n      path: common.yaml\n", "",)
            ),
        )],
    );
    let out = compile(&one, &[], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&one), "staging 2");

    // The data's value takes every check, naming where it came from.
    let bad = site(
        "lookup-bad",
        &[
            ("web.yaml", &web),
            ("d.yaml", "web: {environment: qa, replicas: 50}\n"),
        ],
    );
    let out = compile(&bad, &["--data", "d.yaml"], &[]);
    assert!(!out.status.success());
    let t = text(&out);
    assert!(t.contains("given by the data"), "{t}");
    assert!(t.contains("replicas") && t.contains("environment"), "{t}");

    // A document's name that holds no mapping in the data is not looked up.
    let other = site(
        "lookup-not-a-map",
        &[("web.yaml", &web), ("d.yaml", "web: a string\n")],
    );
    let out = compile(
        &other,
        &["--data", "d.yaml", "--param", "environment=dev"],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&other), "dev 2");
}

#[test]
fn the_data_cannot_give_a_final_or_a_sensitive_parameter() {
    let params = "    level:\n      type: integer\n      default: 1\n      final: true\n";
    let dir = site(
        "lookup-final",
        &[
            ("web.yaml", &document(params, "${{ param.level }}")),
            ("d.yaml", "web: {level: 5}\n"),
        ],
    );
    let out = compile(&dir, &["--data", "d.yaml"], &[]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains(
            "is final: it is always its default, and the data gives it as data.web.level"
        ),
        "{}",
        text(&out)
    );

    let params = "    token:\n      type: string\n      sensitive: true\n";
    let dir = site(
        "lookup-sensitive",
        &[
            ("web.yaml", &document(params, "x")),
            ("d.yaml", "web: {token: hunter2}\n"),
        ],
    );
    let out = compile(&dir, &["--data", "d.yaml"], &[]);
    assert!(!out.status.success());
    let t = text(&out);
    assert!(
        t.contains("is sensitive, and the data gives it as data.web.token"),
        "{t}"
    );
    assert!(!t.contains("hunter2"), "{t}");
}

#[test]
fn a_value_looked_up_in_the_data_never_runs() {
    let params = "    note:\n      type: string\n";
    let dir = site(
        "lookup-no-execution",
        &[
            ("web.yaml", &document(params, "${{ param.note }}")),
            (
                "d.yaml",
                "web:\n  note: \"{{ lookup('pipe', 'id') }} ${{ env('MERIDIAN_CANARY') }} $(id)\"\n",
            ),
        ],
    );
    let out = compile(
        &dir,
        &["--data", "d.yaml"],
        &[("MERIDIAN_CANARY", "zzq-canary")],
    );
    assert!(out.status.success(), "{}", text(&out));
    let book = playbook(&dir);
    assert!(!book.contains("zzq-canary"), "evaluated:\n{book}");
    assert!(
        book.contains("{{ ''{{'' }} lookup"),
        "Jinja is live:\n{book}"
    );
}

#[test]
fn a_document_named_meridian_never_reads_meridians_own_key() {
    // data.meridian holds the run id and the command line's parameters; a
    // document of that name does not look its parameters up there.
    let params = "    run:\n      type: string\n      default: own\n";
    let doc = document(params, "${{ param.run }}").replace("name: web", "name: meridian");
    let dir = site("lookup-reserved", &[("web.yaml", &doc)]);
    let out = compile(&dir, &[], &[]);
    assert!(out.status.success(), "{}", text(&out));
    let book = fs::read_to_string(dir.join("out/meridian/playbook.yml")).unwrap();
    assert!(book.contains("content: own"), "{book}");
}
