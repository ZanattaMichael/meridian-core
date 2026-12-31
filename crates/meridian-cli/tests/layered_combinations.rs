//! Layered data, templates, repeats, conditions and variables together
//! (owner, 2026-12-30: "merge multiple configuration documents or templates
//! together without issues. Conditions, variables (parameters) or any other
//! items need also to be tested"). Both ways the owner asked for, one file
//! and a repository, must give the same compiled result.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn meridian(dir: &Path, args: &[&str]) -> Output {
    let ansible = plugin_binary("meridian-target-ansible");
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .arg("--plugin-dir")
        .arg(ansible.parent().unwrap())
        .current_dir(dir)
        .output()
        .expect("meridian runs")
}

fn bare(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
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
    let dir = scratch(
        env!("CARGO_TARGET_TMPDIR"),
        &format!("layered-combo-{name}"),
    );
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

fn playbook(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(format!("out/{name}/playbook.yml")))
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Two documents, one web and one proxy, read one set of layers; each
/// uses variables, named conditions, `forEach`, `when` and a template.
const WEB: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: ${{ data.hosts.web }}
  variables:
    root: /srv/${{ data.project }}
  conditions:
    is_prod: data.env == 'prod'
  resources:
    - id: nginx_svc
      type: service
      params:
        name: nginx
    - id: site_${{ each.key }}
      type: file
      forEach: data.sites
      when: (each.value.enabled ?? true) && (cond.is_prod || !(each.value.prodOnly ?? false))
      params:
        path: ${{ var.root }}/${{ each.key }}.conf
        content: \"${{ template('templates/site.tmpl', {name: each.key, site: each.value, root: var.root}) }}\"
      notifies:
        - resource: nginx_svc
          action: reload
    - id: banner
      type: file
      when: cond.is_prod
      dependsOn:
        - resource: site_shop
      params:
        path: /etc/motd
        content: ${{ file('templates/banner.txt') }}
";

const PROXY: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: proxy
spec:
  target: ansible
  targetHost:
    from: inline
    host: ${{ data.hosts.proxy }}
  resources:
    - id: upstream_${{ each.key }}
      type: file
      forEach: data.sites
      params:
        path: /etc/haproxy/${{ each.key }}.cfg
        content: \"${{ template('templates/upstream.tmpl', {name: each.key, ports: each.value.ports}) }}\"
";

const SITE_TMPL: &str = "# ${{ name }}
root ${{ root }};
${{ for port in site.ports }}
listen ${{ port }};
${{ end }}
${{ if site.tls ?? false }}
${{ if (site.hsts ?? false) }}
add_header Strict-Transport-Security max-age=31536000;
${{ end }}
ssl on;
${{ else }}
ssl off;
${{ end }}
${{ template('templates/footer.tmpl', {who: name}) }}
";

const FILES: &[(&str, &str)] = &[
    ("web.yaml", WEB),
    ("proxy.yaml", PROXY),
    ("templates/site.tmpl", SITE_TMPL),
    (
        "templates/upstream.tmpl",
        "backend ${{ name }}\n${{ for p in ports }}\n  server s ${{ p }}\n${{ end }}\n",
    ),
    ("templates/footer.tmpl", "# end of ${{ who }}"),
    ("templates/banner.txt", "Production.\n"),
];

const COMMON: &str = "project: shop
env: dev
hosts: {web: web.example.com, proxy: proxy.example.com}
sites:
  shop: {ports: [80], tls: false}
  blog: {ports: [8080]}
";
const PROD: &str = "env: prod
sites:
  shop: {ports: [443], tls: true, hsts: true}
  admin: {ports: [9443], prodOnly: true, tls: true}
  blog: {enabled: false}
";
const NODE: &str = "hosts: {web: web07.example.com}
sites:
  shop: {ports: {$append: [8443]}}
";

const DATA: &str = "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: environment
      path: data/%{env}.yaml
    - name: node
      path: data/node/%{node}.yaml
      optional: true
  merge:
    default: replace
    keys:
      hosts: {strategy: deep}
      sites: {strategy: deep}
      'sites.*.ports': {strategy: append, unique: true}
";

fn repository(name: &str) -> PathBuf {
    let mut files: Vec<(&str, &str)> = FILES.to_vec();
    files.extend([
        ("data.yaml", DATA),
        ("data/common.yaml", COMMON),
        ("data/prod.yaml", PROD),
        ("data/node/web07.yaml", NODE),
    ]);
    site(&format!("repository-{name}"), &files)
}

/// The same layers written in place, in one Data document.
fn one_file(name: &str) -> PathBuf {
    let indent =
        |text: &str| -> String { text.lines().map(|l| format!("        {l}\n")).collect() };
    let data = format!(
        "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: common
      values:
{}    - name: environment
      values:
{}    - name: node
      values:
{}  merge:
    default: replace
    keys:
      hosts: {{strategy: deep}}
      sites: {{strategy: deep}}
      'sites.*.ports': {{strategy: append, unique: true}}
",
        indent(COMMON),
        indent(PROD),
        indent(NODE)
    );
    let mut files: Vec<(&str, &str)> = FILES.to_vec();
    files.push(("data.yaml", &data));
    site(&format!("one-file-{name}"), &files)
}

#[test]
fn many_documents_read_one_set_of_layers_with_templates_and_conditions() {
    let dir = repository("many");
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web07",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let web = playbook(&dir, "web");
    for want in [
        "hosts: web07.example.com",
        "- name: site_shop",
        "- name: site_admin",
        "dest: /srv/shop/shop.conf",
        "listen 80;\n          listen 443;\n          listen 8443;\n",
        "add_header Strict-Transport-Security",
        "ssl on;",
        "# end of shop",
        "- name: banner",
        "Production.",
    ] {
        assert!(web.contains(want), "{want}\n{web}");
    }
    // blog is turned off in prod; every layer's ports for shop, in order.
    assert!(!web.contains("site_blog"), "{web}");
    let proxy = playbook(&dir, "proxy");
    assert!(proxy.contains("hosts: proxy.example.com"), "{proxy}");
    assert!(proxy.contains("upstream_blog"), "{proxy}");
    assert!(
        proxy.contains("server s 443\n") && proxy.contains("server s 8443\n"),
        "{proxy}"
    );
}

#[test]
fn development_takes_the_common_layer_and_leaves_out_prod_only_items() {
    let dir = repository("dev");
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=dev",
            "--set",
            "node=web01",
            "--out",
            "out",
        ],
    );
    // There is no data/dev.yaml: the environment layer is required.
    assert!(!out.status.success());
    assert!(
        text(&out).contains("the file of the layer environment does not exist"),
        "{}",
        text(&out)
    );
    fs::write(dir.join("data/dev.yaml"), "env: dev\n").unwrap();
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=dev",
            "--set",
            "node=web01",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let web = playbook(&dir, "web");
    assert!(
        web.contains("- name: site_blog") && web.contains("ssl off;"),
        "{web}"
    );
    assert!(
        !web.contains("site_admin") && !web.contains("banner"),
        "{web}"
    );
}

#[test]
fn one_file_and_a_repository_compile_to_the_same_files() {
    let (repo, one) = (repository("same"), one_file("same"));
    let args = [
        "compile",
        ".",
        "--set",
        "env=prod",
        "--set",
        "node=web07",
        "--out",
        "out",
    ];
    let a = meridian(&repo, &args);
    let b = meridian(&one, &args);
    assert!(
        a.status.success() && b.status.success(),
        "{}\n{}",
        text(&a),
        text(&b)
    );
    for doc in ["web", "proxy"] {
        assert_eq!(playbook(&repo, doc), playbook(&one, doc), "{doc}");
    }
}

#[test]
fn the_command_line_wins_over_every_layer_in_every_document() {
    let dir = repository("cli");
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web07",
            "--set",
            "project=outlet",
            "--set",
            "hosts.proxy=edge.example.com",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(playbook(&dir, "web").contains("dest: /srv/outlet/shop.conf"));
    assert!(playbook(&dir, "proxy").contains("hosts: edge.example.com"));
    // --set keeps the keys beside the one it sets.
    assert!(playbook(&dir, "web").contains("hosts: web07.example.com"));
}

#[test]
fn explain_agrees_with_what_was_compiled() {
    let dir = repository("explain");
    let out = bare(
        &dir,
        &[
            "explain",
            "data.sites.shop.ports",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web07",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .starts_with("data.sites.shop.ports = [80,443,8443]    merge: append, unique\n"),
        "{}",
        text(&out)
    );
}

/// An item its own `when` leaves out, named by another resource, is
/// reported as removed, as any resource a `when` removes is.
#[test]
fn a_resource_that_names_a_removed_item_says_so() {
    let dir = repository("removed");
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web07",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    fs::write(
        dir.join("web.yaml"),
        WEB.replace("- resource: site_shop", "- resource: site_blog"),
    )
    .unwrap();
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web07",
            "--out",
            "out",
        ],
    );
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out)
            .contains("resource \"banner\" depends on \"site_blog\", which its `when` removed"),
        "{}",
        text(&out)
    );
}

#[test]
fn validate_checks_the_names_a_repeat_can_give() {
    let dir = repository("validate");
    fs::write(
        dir.join("web.yaml"),
        WEB.replace("- resource: site_shop", "- resource: nothing"),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(["validate", "web.yaml"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        text(&out).contains("depends on unknown resource \"nothing\""),
        "{}",
        text(&out)
    );
}
