//! `forEach`, `file()` and `template()` (issue 448 part 3, decision 0098):
//! a resource repeated per item, and text read or rendered from beside the
//! document. Both ways stay whole: one file repeats with `forEach` and
//! inline interpolations, a repository renders `.tmpl` files.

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

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn site(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("templates-{name}"));
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

fn document(resources: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: site
spec:
  target: ansible
  targetHost:
    from: inline
    host: web.example.com
  resources:
{resources}"
    )
}

const SITES: &str = "sites:
  shop: {ports: [80, 443], tls: true}
  blog: {ports: [8080]}
  old: {ports: [81], enabled: false}
";

const VHOST: &str = "server {
    server_name ${{ name }};
    ${{ for port in site.ports }}
    listen ${{ port }};
    ${{ end }}
    ${{ if site.tls ?? false }}
    ssl_certificate /etc/ssl/${{ name }}.pem;
    ${{ else }}
    # plain http
    ${{ end }}
}
";

fn compile(dir: &Path) -> Output {
    meridian(
        dir,
        &[
            "compile",
            "site.yaml",
            "--data",
            "data.yaml",
            "--out",
            "out",
        ],
    )
}

fn playbook(dir: &Path) -> String {
    fs::read_to_string(dir.join("out/site/playbook.yml")).unwrap()
}

#[test]
fn a_repository_renders_a_template_per_item() {
    let dir = site(
        "repository",
        &[
            (
                "site.yaml",
                &document(
                    "    - id: nginx_svc
      type: service
      params: {name: nginx}
    - id: vhost_${{ each.key }}
      forEach: data.sites
      when: each.value.enabled ?? true
      type: file
      params:
        path: /etc/nginx/sites-enabled/${{ each.key }}.conf
        content: \"${{ template('templates/vhost.conf.tmpl', {name: each.key, site: each.value}) }}\"
      notifies:
        - {resource: nginx_svc, action: reload}
    - id: motd
      type: file
      dependsOn: [{resource: vhost_shop}]
      params:
        path: /etc/motd
        content: ${{ file('templates/motd.txt') }}
",
                ),
            ),
            ("templates/vhost.conf.tmpl", VHOST),
            ("templates/motd.txt", "Welcome.\n"),
            ("data.yaml", SITES),
        ],
    );
    let out = compile(&dir);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("resource \"vhost_old\": each.value.enabled ?? true is false"));
    let playbook = playbook(&dir);
    for want in [
        "- name: vhost_shop",
        "server_name shop;\n              listen 80;\n              listen 443;\n              ssl_certificate /etc/ssl/shop.pem;\n",
        "server_name blog;\n              listen 8080;\n              # plain http\n",
        "dest: /etc/nginx/sites-enabled/blog.conf",
        "Welcome.",
    ] {
        assert!(playbook.contains(want), "{want}\n{playbook}");
    }
    assert!(!playbook.contains("vhost_old"), "{playbook}");
    // A block tag leaves no line behind.
    assert!(!playbook.contains("${{"), "{playbook}");
}

#[test]
fn one_file_repeats_with_inline_interpolations() {
    let dir = site(
        "one-file",
        &[
            (
                "site.yaml",
                &document(
                    "    - id: user_${{ each.value.name }}
      forEach: data.users
      type: file
      params:
        path: /home/${{ each.value.name }}/.profile
        content: \"# user ${{ each.index }} of ${{ length(data.users) }}\"
",
                ),
            ),
            ("data.yaml", "users: [{name: ann}, {name: bob}]\n"),
        ],
    );
    let out = compile(&dir);
    assert!(out.status.success(), "{}", text(&out));
    let playbook = playbook(&dir);
    assert!(playbook.contains("- name: user_ann"), "{playbook}");
    assert!(playbook.contains("content: '# user 1 of 2'"), "{playbook}");
}

#[test]
fn an_empty_collection_repeats_nothing() {
    let dir = site(
        "empty",
        &[
            (
                "site.yaml",
                &document(
                    "    - id: keep
      type: file
      params: {path: /etc/keep, content: x}
    - id: site_${{ each.key }}
      forEach: data.sites ?? {}
      type: file
      params: {path: /etc/x, content: x}
",
                ),
            ),
            ("data.yaml", "other: 1\n"),
        ],
    );
    let out = compile(&dir);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!playbook(&dir).contains("site_"));
}

#[test]
fn mistakes_are_refused_with_where_they_are() {
    let resource = |body: &str| document(body);
    let cases: &[(&str, &str, &str)] = &[
        (
            "id-without-each",
            "    - id: site\n      forEach: data.sites\n      type: file\n      params: {path: /x}\n",
            "its id must read each",
        ),
        (
            "each-outside",
            "    - id: site\n      type: file\n      params: {path: '/x/${{ each.key }}'}\n",
            "each",
        ),
        (
            "placed-id-outside",
            "    - id: 'site_${{ data.x }}'\n      type: file\n      params: {path: /x}\n",
            "an id is placed only in a resource with forEach",
        ),
        (
            "same-id",
            "    - id: 'site_${{ each.value.port }}'\n      forEach: data.sites\n      type: file\n      params: {path: /x}\n",
            "both give the id",
        ),
        (
            "not-a-list",
            "    - id: 'site_${{ each.key }}'\n      forEach: data.count\n      type: file\n      params: {path: /x}\n",
            "forEach goes over a list or a mapping, not",
        ),
        (
            "climbs-out",
            "    - id: f\n      type: file\n      params: {path: /x, content: \"${{ file('../secret.txt') }}\"}\n",
            "may not leave it",
        ),
        (
            "absolute",
            "    - id: f\n      type: file\n      params: {path: /x, content: \"${{ file('/etc/passwd') }}\"}\n",
            "may not leave it",
        ),
        (
            "missing",
            "    - id: f\n      type: file\n      params: {path: /x, content: \"${{ file('nothing.txt') }}\"}\n",
            "no such file beside the document",
        ),
        (
            "unclosed",
            "    - id: f\n      type: file\n      params: {path: /x, content: \"${{ template('open.tmpl') }}\"}\n",
            "open.tmpl:1: this block has no end",
        ),
        (
            "itself",
            "    - id: f\n      type: file\n      params: {path: /x, content: \"${{ template('self.tmpl') }}\"}\n",
            "templates call each other more than 8 deep",
        ),
    ];
    for (name, body, expected) in cases {
        let dir = site(
            &format!("mistake-{name}"),
            &[
                ("site.yaml", &resource(body)),
                (
                    "data.yaml",
                    "sites: {a: {port: 80}, b: {port: 80}}\ncount: 3\n",
                ),
                ("open.tmpl", "${{ if true }}\nx\n"),
                ("self.tmpl", "${{ template('self.tmpl') }}\n"),
            ],
        );
        let out = compile(&dir);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
    }
}

#[cfg(unix)]
#[test]
fn adversarial_a_link_cannot_lead_a_file_outside_the_directory() {
    let outside = site("outside", &[("secret.txt", "s3cret\n")]);
    let dir = site(
        "link",
        &[
            (
                "site.yaml",
                &document(
                    "    - id: f\n      type: file\n      params: {path: /x, content: \"${{ file('link.txt') }}\"}\n",
                ),
            ),
            ("data.yaml", "a: 1\n"),
        ],
    );
    let _ = fs::remove_file(dir.join("link.txt"));
    std::os::unix::fs::symlink(outside.join("secret.txt"), dir.join("link.txt")).unwrap();
    let out = compile(&dir);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("a link to outside the document's directory"),
        "{}",
        text(&out)
    );
    assert!(!text(&out).contains("s3cret"));
}

#[test]
fn a_secret_cannot_shape_the_document() {
    let dir = site(
        "secret",
        &[
            (
                "site.yaml",
                &document(
                    "    - id: 'f_${{ each.key }}'\n      forEach: secret.token\n      type: file\n      params: {path: /x}\n",
                )
                .replace(
                    "  resources:",
                    "  secrets:\n    - {name: token, from: env, key: TOKEN}\n  resources:",
                ),
            ),
            ("data.yaml", "a: 1\n"),
        ],
    );
    let out = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(["validate", "site.yaml"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("forEach reads a secret"),
        "{}",
        text(&out)
    );
}
