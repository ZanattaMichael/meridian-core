//! `kind: Composite` through the command: an instance expands into the
//! composite's resources, edges reach all of them, a composite is sealed
//! from the document using it, every mistake is found, and what an instance
//! is given is still only data to the tool (issue 448 part 5).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn meridian(dir: &Path, args: &[&str]) -> Output {
    meridian_env(dir, args, &[])
}

fn meridian_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let ansible = plugin_binary("meridian-target-ansible");
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir);
    for (k, v) in env {
        command.env(k, v);
    }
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
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("composites-{name}"));
    for (file, body) in files {
        fs::write(dir.join(file), body).unwrap();
    }
    dir
}

fn book(dir: &Path) -> String {
    fs::read_to_string(dir.join("out/web/playbook.yml")).unwrap()
}

/// The order the playbook's tasks run in, by name.
fn tasks(dir: &Path) -> Vec<String> {
    book(dir)
        .lines()
        .filter_map(|l| l.strip_prefix("    - name: "))
        .map(str::to_owned)
        .collect()
}

fn composite(name: &str, spec: &str) -> String {
    format!("apiVersion: meridian/v1\nkind: Composite\nmetadata:\n  name: {name}\nspec:\n{spec}")
}

fn document(resources: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost: {{from: inline, host: web1}}
  resources:
{resources}"
    )
}

const SITE: &str = "  parameters:
    name: {type: string}
    port: {type: integer, default: 80}
    root: {type: string, default: \"/srv/${{ param.name }}\"}
  resources:
    - id: root
      type: file
      state: directory
      params: {path: \"${{ param.root }}\"}
    - id: vhost
      type: file
      params:
        path: /etc/nginx/${{ param.name }}.conf
        content: \"listen ${{ param.port }}; root ${root.path};\"
      dependsOn: [{resource: root}]
";

#[test]
fn an_instance_becomes_the_composites_resources_named_after_it() {
    let dir = site(
        "expand",
        &[
            ("site.yaml", &composite("nginx_site", SITE)),
            (
                "web.yaml",
                &document(
                    "    - id: shop
      composite: nginx_site
      with: {name: shop, port: 8443}
    - id: blog
      composite: nginx_site
      with: {name: blog}
",
                ),
            ),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        tasks(&dir),
        ["shop_root", "shop_vhost", "blog_root", "blog_vhost"]
    );
    let book = book(&dir);
    // A default reads another parameter; a reference to an inner resource
    // follows its new name.
    assert!(
        book.contains("content: listen 8443; root /srv/shop;"),
        "{book}"
    );
    assert!(
        book.contains("content: listen 80; root /srv/blog;"),
        "{book}"
    );
}

/// The owner's both ways: a composite beside the document in one file
/// works the same as one in a file of its own.
#[test]
fn a_composite_in_the_same_file_as_the_document_works_the_same() {
    let one = format!(
        "{}---\n{}",
        composite("nginx_site", SITE),
        document("    - id: shop\n      composite: nginx_site\n      with: {name: shop}\n")
    );
    let dir = site("one-file", &[("site.yaml", &one)]);
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(tasks(&dir), ["shop_root", "shop_vhost"]);
}

#[test]
fn repeats_conditions_and_nesting_apply_to_the_whole_of_an_instance() {
    let cert = composite(
        "cert",
        "  parameters:\n    name: {type: string}\n  resources:\n    - id: pem\n      type: file\n      params: {path: \"/etc/ssl/${{ param.name }}.pem\", content: x}\n",
    );
    let tls_site = composite(
        "tls_site",
        "  parameters:
    name: {type: string}
    tls: {type: bool, default: false}
  resources:
    - id: page
      type: file
      params: {path: \"/srv/${{ param.name }}\", content: x}
    - id: cert
      when: param.tls
      composite: cert
      with: {name: \"${{ param.name }}\"}
    - id: extra_${{ each.value }}
      forEach: \"['a', 'b']\"
      type: file
      params: {path: \"/srv/${{ param.name }}/${{ each.value }}\", content: x}
",
    );
    let dir = site(
        "whole",
        &[
            ("c.yaml", &format!("{cert}---\n{tls_site}")),
            (
                "web.yaml",
                &document(
                    "    - id: site_${{ each.key }}
      forEach: data.sites
      composite: tls_site
      with: \"${{ each.value }}\"
    - id: gone
      when: \"false\"
      composite: tls_site
      with: {name: gone}
",
                ),
            ),
        ],
    );
    fs::write(
        dir.join("data.json"),
        r#"{"sites": {"shop": {"name": "shop", "tls": true}, "blog": {"name": "blog"}}}"#,
    )
    .unwrap();
    let out = meridian(
        &dir,
        &["compile", ".", "--out", "out", "--data", "data.json"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        tasks(&dir),
        [
            "site_blog_page",
            "site_blog_extra_a",
            "site_blog_extra_b",
            "site_shop_page",
            "site_shop_cert_pem",
            "site_shop_extra_a",
            "site_shop_extra_b",
        ]
    );
    let said = text(&out);
    assert!(said.contains("resource \"gone\": false"), "{said}");
    assert!(
        said.contains("resource \"site_blog_cert\": param.tls is false"),
        "{said}"
    );
}

#[test]
fn an_edge_to_an_instance_reaches_every_one_of_its_resources() {
    let dir = site(
        "edges",
        &[
            ("site.yaml", &composite("nginx_site", SITE)),
            (
                "web.yaml",
                &document(
                    "    - id: svc
      type: service
      state: running
      params: {name: nginx}
      dependsOn: [{resource: shop}]
    - id: pkg
      type: package
      params: {name: nginx}
    - id: shop
      composite: nginx_site
      with: {name: shop}
      dependsOn: [{resource: pkg}]
      notifies: [{resource: svc, action: reload}]
",
                ),
            ),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    // The package before every resource of shop, and the service after.
    // The handler last: shop's resources each notify it.
    assert_eq!(
        tasks(&dir),
        ["pkg", "shop_root", "shop_vhost", "svc", "reload svc"]
    );
    let book = book(&dir);
    assert_eq!(book.matches("notify:").count(), 2, "{book}");
}

#[test]
fn validate_finds_every_mistake_with_composites() {
    let bad = composite(
        "bad",
        "  parameters:
    name: {type: string}
  resources:
    - id: reads_data
      type: file
      params: {path: \"/x/${{ data.env }}\", content: x}
    - id: reads_secret
      type: file
      params: {path: /y, content: \"${{ secret.s }}\"}
    - id: reads_var
      type: file
      when: var.x == 1
      params: {path: /z, content: x}
    - id: crosses
      type: file
      params: {path: /w, content: x}
      dependsOn: [{document: other, resource: r}]
",
    );
    let a = composite("a", "  resources:\n    - id: b\n      composite: b\n");
    let b = composite("b", "  resources:\n    - id: a\n      composite: a\n");
    let tf = composite(
        "tf_only",
        "  targets: [terraform]\n  resources:\n    - id: r\n      type: file\n      params: {path: /x, content: x}\n",
    );
    let dir = site(
        "mistakes",
        &[
            ("c.yaml", &format!("{bad}---\n{a}---\n{b}---\n{tf}")),
            (
                "web.yaml",
                &document(
                    "    - id: one
      composite: nosuch
    - id: two
      type: file
      composite: bad
      params: {path: /x}
      with: {name: x}
    - id: three
      type: file
      params: {path: /x, content: x}
      with: {name: x}
    - id: four
      composite: tf_only
    - id: five
      type: file
      params: {path: /y, content: x}
      notifies: [{resource: four, action: reload}]
    - id: six
      composite: bad
      with: 5
",
                ),
            ),
        ],
    );
    let said = text(&meridian(&dir, &["validate", "."]));
    for want in [
        "spec.resources[0].params.path: a composite reads only its parameters, its own functions and meridian, so it means the same wherever it is used: give the value to it in with",
        "spec.resources[1].params.content: a composite reads only its parameters: give the secret to it in with, as a sensitive parameter",
        "spec.resources[2].when: var.x is not declared",
        "spec.resources[3].dependsOn[0].document: a composite's resources depend on each other",
        "composite \"a\" uses itself, directly or through another, so it could never be expanded: a -> b -> a",
    ] {
        assert!(said.contains(want), "want {want:?} in:\n{said}");
    }
    // The composites are checked first; with them right, the document is.
    let fixed = a.replace(
        "composite: b",
        "type: file\n      params: {path: /x, content: x}",
    );
    fs::write(
        dir.join("c.yaml"),
        format!("{fixed}---\n{tf}---\n{}", composite("bad", SITE)),
    )
    .unwrap();
    let said = text(&meridian(&dir, &["validate", "."]));
    for want in [
        "spec.resources[0].composite: unknown composite \"nosuch\": no Composite document of the run is named so",
        "spec.resources[1].type: an instance of a composite has no type",
        "spec.resources[1].params: an instance of a composite gives its values in with, not params",
        "spec.resources[2].with: with gives a composite's parameters, and this resource is not an instance of one",
        "spec.resources[3].composite: composite \"tf_only\" is for terraform, and this document's target is ansible",
        "spec.resources[4].notifies[0].resource: resource \"five\" notifies \"four\", an instance of a composite: notify one of its resources, as four_<id>",
        "spec.resources[5].with: with is a mapping of the composite's parameters, or one expression that gives one, not a number",
    ] {
        assert!(said.contains(want), "want {want:?} in:\n{said}");
    }
}

#[test]
fn what_an_instance_gives_is_checked_against_the_parameters() {
    for (name, with, want) in [
        (
            "unknown",
            "{name: x, colour: red}",
            "composite \"nginx_site\" has no parameter \"colour\" (it takes: name, port, root)",
        ),
        (
            "missing",
            "{port: 1}",
            "spec.parameters.name: required, and the instance's with does not give it",
        ),
        (
            "type",
            "{name: x, port: high}",
            "spec.parameters.port: \"high\" is a string, and must be of type integer",
        ),
        (
            "not-a-map",
            "\"${{ [1, 2] }}\"",
            "with gives a list, and a composite's parameters are a mapping",
        ),
    ] {
        let dir = site(
            &format!("with-{name}"),
            &[
                ("site.yaml", &composite("nginx_site", SITE)),
                (
                    "web.yaml",
                    &document(&format!(
                        "    - id: shop\n      composite: nginx_site\n      with: {with}\n"
                    )),
                ),
            ],
        );
        let out = meridian(&dir, &["compile", ".", "--out", "out"]);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(
            text(&out).contains(want),
            "{name}: want {want:?} in:\n{}",
            text(&out)
        );
    }
}

/// What an instance is given from data is data to the tool: Jinja in it is
/// shown, not run, and Meridian's own `${{` in it is never worked out.
#[test]
fn what_an_instance_is_given_from_data_never_runs() {
    let dir = site(
        "no-execution",
        &[
            ("site.yaml", &composite("nginx_site", SITE)),
            (
                "web.yaml",
                &document("    - id: shop\n      composite: nginx_site\n      with: {name: \"${{ data.name }}\"}\n"),
            ),
        ],
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--out",
            "out",
            "--set",
            "name=x{{ lookup('pipe','id') }}${{ env('HOME') }}",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let book = book(&dir);
    assert!(
        book.contains("x{{ '{{' }} lookup('pipe','id') }}${{ '{{' }} env('HOME') }}"),
        "{book}"
    );
}

/// A secret reaches a composite only as a sensitive parameter given in
/// with, and is never written.
#[test]
fn a_secret_given_to_a_composite_is_never_written() {
    let vault = composite(
        "vault_file",
        "  parameters:\n    token: {type: string, sensitive: true}\n  resources:\n    - id: f\n      type: file\n      params: {path: /etc/token, content: \"${{ param.token }}\"}\n",
    );
    let doc = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost: {from: inline, host: web1}
  secrets:
    - name: token
      from: env
      key: COMPOSITE_TEST_TOKEN
  resources:
    - id: v
      composite: vault_file
      with: {token: \"${{ secret.token }}\"}
";
    let dir = site("secret", &[("c.yaml", &vault), ("web.yaml", doc)]);
    let out = meridian_env(
        &dir,
        &["compile", ".", "--out", "out"],
        &[("COMPOSITE_TEST_TOKEN", "s3cr3t-composite-value")],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains("s3cr3t-composite-value"));
    for entry in walk(&dir.join("out")) {
        let body = String::from_utf8_lossy(&fs::read(&entry).unwrap()).into_owned();
        assert!(
            !body.contains("s3cr3t-composite-value"),
            "{} holds the secret",
            entry.display()
        );
    }
}

/// Repeats inside repeats stop at a limit, with a message, quickly.
#[test]
fn repeats_inside_repeats_stop_at_a_limit() {
    let many = composite(
        "many",
        "  resources:\n    - id: r_${{ each.value }}\n      forEach: range(10000)\n      type: file\n      params: {path: \"/x/${{ each.value }}\", content: x}\n",
    );
    let dir = site(
        "bomb",
        &[
            ("c.yaml", &many),
            (
                "web.yaml",
                &document("    - id: i_${{ each.value }}\n      forEach: range(10000)\n      composite: many\n"),
            ),
        ],
    );
    let started = Instant::now();
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "took {:?}",
        started.elapsed()
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains("the document expands to more than 50000 resources"),
        "{}",
        text(&out)
    );
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
