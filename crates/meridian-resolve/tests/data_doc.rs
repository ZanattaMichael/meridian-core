//! The `Data` document (decision 0096): its fields, its strategies, and the
//! loader that serves its layers.

use std::fs;
use std::path::Path;

use meridian_ir::{parse_value, Value};
use meridian_resolve::*;

fn v(yaml: &str) -> Value {
    parse_value("literal", yaml.as_bytes()).unwrap()
}

fn doc(spec: &str) -> Result<DataDocument, String> {
    DataDocument::parse(
        "data.yaml",
        format!("apiVersion: meridian/v1\nkind: Data\nmetadata: {{name: site}}\n{spec}").as_bytes(),
    )
    .map_err(|e| e.to_string())
}

fn scope(pairs: &[(&str, &str)]) -> Scope {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn the_strategies_map_onto_the_engine() {
    let d = doc("spec:
  layers: [{name: common, path: common.yaml}]
  merge:
    default: deep
    keys:
      a: {strategy: replace}
      b: {strategy: append}
      c: {strategy: append, unique: true}
      d: {strategy: append, unique: true, key: name}
")
    .unwrap();
    let h = &d.hierarchy;
    assert_eq!(h.default.strategy, Some(Strategy::DeepMerge));
    assert_eq!(h.keys["a"].strategy, Some(Strategy::FirstFound));
    assert_eq!(h.keys["b"].strategy, Some(Strategy::Append));
    assert_eq!(h.keys["c"].strategy, Some(Strategy::Append));
    assert!(h.keys["c"].unique);
    assert_eq!(h.keys["d"].dedup_key, "name");
    assert_eq!(h.strictness, Strictness::Lenient);
}

#[test]
fn append_keeps_repeats_and_unique_drops_them() {
    let d = doc("spec:
  layers:
    - {name: one, values: {a: [x, y], b: [x, y]}}
    - {name: two, values: {a: [y, z], b: [y, z]}}
  merge:
    keys:
      a: {strategy: append}
      b: {strategy: append, unique: true}
")
    .unwrap();
    let loader = d.loader(Path::new("."), &Scope::new()).unwrap();
    let resolved = resolve(&d.hierarchy, &Scope::new(), &loader).unwrap();
    assert_eq!(resolved.data["a"], v("[x, y, y, z]"));
    assert_eq!(resolved.data["b"], v("[x, y, z]"));
}

#[test]
fn a_missing_layer_is_empty_only_when_optional() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("data-doc-optional");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("common.yaml"), "a: 1\n").unwrap();
    let d = doc("spec:
  layers:
    - {name: common, path: common.yaml}
    - {name: node, path: 'node/%{node}.yaml', optional: true}
    - {name: env, path: 'env/%{env}.yaml'}
")
    .unwrap();
    let s = scope(&[("node", "web01"), ("env", "prod")]);
    let loader = d.loader(&dir, &s).unwrap();
    let err = resolve(&d.hierarchy, &s, &loader).unwrap_err().to_string();
    assert!(
        err.contains("the file of the layer env does not exist") && !err.contains("node"),
        "{err}"
    );
    fs::create_dir_all(dir.join("env")).unwrap();
    fs::write(dir.join("env/prod.yaml"), "a: 2\n").unwrap();
    let resolved = resolve(&d.hierarchy, &s, &loader).unwrap();
    assert_eq!(resolved.data["a"], v("2"));
    assert!(!resolved.layers[1].found);
    assert_eq!(
        d.names(&s).unwrap()[1],
        ("node/web01.yaml".to_owned(), "node".to_owned())
    );
}

#[test]
fn a_data_document_is_told_apart_from_other_kinds() {
    assert!(is_data_document(&v(
        "{apiVersion: meridian/v1, kind: Data}"
    )));
    assert!(!is_data_document(&v(
        "{apiVersion: meridian/v1, kind: ResourceSet}"
    )));
    assert!(!is_data_document(&v("[1]")));
}

#[test]
fn mistakes_are_refused_with_where_they_are() {
    let cases = [
        ("spec: {layers: [{path: a.yaml}]}", "spec.layers[0].name: missing required field"),
        ("spec: {layers: [{name: 'a b', path: a.yaml}]}", "must be letters, digits, - and _"),
        ("spec: {layers: [{name: a, values: {x: 1}, optional: true}]}", "a values or from layer is always there"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {strategy: deep, unique: true}}}}", "unique and sortBy go with strategy append, prepend or mergeByKey"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {strategy: append, key: id}}}}", "goes with unique: true or mergeByKey"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {default: sideways}}", "unknown strategy \"sideways\""),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {default: mergeByKey}}", "mergeByKey needs a key, so it is given per key"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {strategy: mergeByKey}}}}", "mergeByKey needs the field"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {strategy: append, nulls: drop}}}}", "expected keep or remove"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {'a..b': {strategy: deep}}}}", "empty part between dots"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {unique: true}}}}", "strategy: missing required field"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {final: true, nulls: remove}}}}", "nulls goes with a strategy"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {'firewall.rules': {strategy: append}}}}", "spec.merge.keys.firewall.rules: this rule never applies: firewall merges with replace"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {default: deep, keys: {services: {strategy: forbid}, 'services.*.ports': {strategy: append}}}}", "services merges with forbid"),
        ("spec: {layers: [{name: a, path: a.yaml}, {name: b, path: a.yaml}]}", ""),
    ];
    for (spec, expected) in cases {
        match doc(spec) {
            Err(e) => assert!(e.contains(expected), "{spec}: {e}"),
            // Two layers on one file are caught when the paths expand.
            Ok(d) => {
                let e = d
                    .loader(Path::new("."), &Scope::new())
                    .unwrap_err()
                    .to_string();
                assert!(
                    e.contains("spec.layers[1] (b)") && e.contains("cannot appear twice"),
                    "{e}"
                );
            }
        }
    }
    let e = DataDocument::parse("x", b"apiVersion: v1\nkind: Data\nmetadata: {name: x}\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains("apiVersion: expected meridian/v1"), "{e}");
}

/// Resolves inline layers with `merge` as the document's `spec.merge`.
fn merged(layers: &[&str], merge: &str) -> Result<Data, String> {
    let layers: Vec<String> = layers
        .iter()
        .enumerate()
        .map(|(i, values)| format!("    - {{name: l{i}, values: {values}}}\n"))
        .collect();
    let d = doc(&format!(
        "spec:\n  layers:\n{}  merge:\n{merge}",
        layers.concat()
    ))?;
    let loader = d
        .loader(Path::new("."), &Scope::new())
        .map_err(|e| e.to_string())?;
    resolve(&d.hierarchy, &Scope::new(), &loader)
        .map(|r| r.data)
        .map_err(|e| e.to_string())
}

#[test]
fn prepend_puts_the_nearer_layer_first() {
    let data = merged(
        &["{path: [/usr/bin, /bin]}", "{path: [/opt/bin, /bin]}"],
        "    keys: {path: {strategy: prepend, unique: true}}\n",
    )
    .unwrap();
    assert_eq!(data["path"], v("[/opt/bin, /bin, /usr/bin]"));
}

#[test]
fn merge_by_key_merges_matching_items_and_keeps_the_rest() {
    let data = merged(
        &[
            "{users: [{name: ann, shell: /bin/sh, groups: [a]}, {name: bob, shell: /bin/sh}]}",
            "{users: [{name: ann, shell: /bin/bash}, {name: cy, shell: /bin/zsh}]}",
        ],
        "    keys: {users: {strategy: mergeByKey, key: name}}\n",
    )
    .unwrap();
    assert_eq!(
        data["users"],
        v(
            "[{name: ann, shell: /bin/bash, groups: [a]}, {name: bob, shell: /bin/sh}, \
           {name: cy, shell: /bin/zsh}]"
        )
    );
}

#[test]
fn sort_by_orders_the_merged_list() {
    let data = merged(
        &[
            "{rules: [{name: ssh, priority: 200}]}",
            "{rules: [{name: web, priority: 100}, {name: ssh, priority: 200}]}",
        ],
        "    keys: {rules: {strategy: append, unique: true, key: name, sortBy: priority}}\n",
    )
    .unwrap();
    assert_eq!(
        data["rules"],
        v("[{name: web, priority: 100}, {name: ssh, priority: 200}]")
    );
}

#[test]
fn key_paths_and_wildcards_set_a_rule_below_the_top() {
    let data = merged(
        &[
            "{services: {web: {ports: [80], env: {A: 1}}, db: {ports: [5432]}}}",
            "{services: {web: {ports: [443], env: {B: 2}}, db: {ports: [5433]}}}",
        ],
        "    default: deep\n    keys:\n      'services.*.ports': {strategy: append}\n      \
         'services.db.ports': {strategy: replace}\n",
    )
    .unwrap();
    assert_eq!(
        data["services"],
        v("{web: {ports: [80, 443], env: {A: 1, B: 2}}, db: {ports: [5433]}}")
    );
}

#[test]
fn directives_override_the_strategy_for_one_value() {
    let data = merged(
        &[
            "{packages: [curl, vim], ntp: {servers: [a, b], drift: x}, motd: hi}",
            "{packages: {$replace: [nginx]}, ntp: {servers: {$prepend: [z]}, drift: {$unset: true}}, \
             motd: {$unset: true}}",
        ],
        "    default: deep\n    keys: {packages: {strategy: append}}\n",
    )
    .unwrap();
    assert_eq!(data["packages"], v("[nginx]"));
    assert_eq!(data["ntp"], v("{servers: [z, a, b]}"));
    assert!(!data.contains_key("motd"));
}

#[test]
fn nulls_remove_drops_keys_a_layer_sets_to_null() {
    let data = merged(
        &["{site: {a: 1, b: 2}}", "{site: {b: null}}"],
        "    default: deep\n    keys: {site: {strategy: deep, nulls: remove}}\n",
    )
    .unwrap();
    assert_eq!(data["site"], v("{a: 1}"));
}

#[test]
fn forbid_and_final_refuse_a_second_layer() {
    let e = merged(
        &["{owner: ann}", "{owner: bob}"],
        "    keys: {owner: {strategy: forbid}}\n",
    )
    .unwrap_err();
    assert!(
        e.contains("owner is set by layer l0 and by layer l1"),
        "{e}"
    );
    let e = merged(
        &["{tls: {version: '1.3'}}", "{tls: {version: '1.2'}}"],
        "    default: deep\n    keys: {'tls.version': {final: true}}\n",
    )
    .unwrap_err();
    assert!(
        e.contains("tls.version is final: layer l1 changes what layer l0 set"),
        "{e}"
    );
    // The same value again is no change.
    merged(
        &["{tls: {version: '1.3'}}", "{tls: {version: '1.3'}}"],
        "    default: deep\n    keys: {'tls.version': {final: true}}\n",
    )
    .unwrap();
}

#[test]
fn one_file_and_a_repository_merge_the_same() {
    // The owner's rule: one self-contained file and a tree of files are
    // both first-class. The same layers inline and on disk give one result.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("data-doc-both-ways");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.yaml"), "users: [{name: ann, uid: 1}]\n").unwrap();
    fs::write(dir.join("b.yaml"), "users: [{name: ann, shell: sh}]\n").unwrap();
    let merge = "  merge: {keys: {users: {strategy: mergeByKey, key: name}}}\n";
    let files = doc(&format!(
        "spec:\n  layers: [{{name: a, path: a.yaml}}, {{name: b, path: b.yaml}}]\n{merge}"
    ))
    .unwrap();
    let loader = files.loader(&dir, &Scope::new()).unwrap();
    let from_files = resolve(&files.hierarchy, &Scope::new(), &loader)
        .unwrap()
        .data;
    let inline = merged(
        &[
            "{users: [{name: ann, uid: 1}]}",
            "{users: [{name: ann, shell: sh}]}",
        ],
        "    keys: {users: {strategy: mergeByKey, key: name}}\n",
    )
    .unwrap();
    assert_eq!(from_files, inline);
    assert_eq!(inline["users"], v("[{name: ann, uid: 1, shell: sh}]"));
}

#[test]
fn explain_describes_the_rule_of_a_path() {
    let d = doc("spec:
  layers: [{name: a, path: a.yaml}]
  merge:
    default: deep
    keys:
      rules: {strategy: append, unique: true, key: name, sortBy: priority}
      'tls.version': {final: true}
      'nginx.tls.minimum': {final: true}
      nginx: {strategy: replace}
")
    .unwrap();
    let path = |p: &str| p.split('.').map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(
        describe(&d.hierarchy.effective(&path("rules"))),
        "append, unique, key: name, sortBy: priority"
    );
    assert_eq!(
        describe(&d.hierarchy.effective(&path("tls.version"))),
        "deep, final"
    );
    assert_eq!(describe(&d.hierarchy.effective(&path("tls"))), "deep");
    assert_eq!(
        describe(&d.hierarchy.effective(&path("nginx.tls.minimum"))),
        "replace, final"
    );
}

/// Review of part 2: a nearer layer may not get past `final` or `forbid` by
/// replacing, unsetting or nulling a key above the guarded one.
#[test]
fn final_and_forbid_hold_when_a_layer_replaces_a_key_above() {
    let cases = [
        // `replace`, the default, replaces `tls` whole.
        (
            "{tls: {minimumVersion: '1.0'}}",
            "    keys: {'tls.minimumVersion': {final: true}}\n",
        ),
        // `$replace` and `$unset` on the parent under `deep`.
        (
            "{tls: {$replace: {minimumVersion: '1.0'}}}",
            "    default: deep\n    keys: {'tls.minimumVersion': {final: true}}\n",
        ),
        (
            "{tls: {$unset: true}}",
            "    default: deep\n    keys: {'tls.minimumVersion': {final: true}}\n",
        ),
        // `null` under an inherited `nulls: remove`.
        (
            "{tls: {minimumVersion: null}}",
            "    keys:\n      tls: {strategy: deep, nulls: remove}\n      \
             'tls.minimumVersion': {final: true}\n",
        ),
    ];
    for (nearer, merge) in cases {
        let e = merged(&["{tls: {minimumVersion: '1.2'}}", nearer], merge).unwrap_err();
        assert!(
            e.contains("tls.minimumVersion is final: layer l1 changes what layer l0 set"),
            "{nearer}: {e}"
        );
    }
    // Forbid: a nearer layer that writes the key inside a replaced parent.
    let e = merged(
        &["{site: {owner: ann}}", "{site: {owner: bob}}"],
        "    keys: {'site.owner': {strategy: forbid}}\n",
    )
    .unwrap_err();
    assert!(
        e.contains("site.owner is set by layer l0 and by layer l1"),
        "{e}"
    );
    let e = merged(
        &["{site: {owner: ann}}", "{site: {$unset: true}}"],
        "    default: deep\n    keys: {'site.owner': {strategy: forbid}}\n",
    )
    .unwrap_err();
    assert!(
        e.contains(
            "site.owner is set by layer l0; its strategy is forbid, so layer l1 may not change it"
        ),
        "{e}"
    );
}

#[test]
fn final_on_a_mapping_compares_the_merged_result() {
    // Under deep, repeating part of a final mapping changes nothing.
    merged(
        &[
            "{tls: {version: '1.3', ciphers: [a]}}",
            "{tls: {version: '1.3'}}",
        ],
        "    default: deep\n    keys: {tls: {strategy: deep, final: true}}\n",
    )
    .unwrap();
    let e = merged(
        &[
            "{tls: {version: '1.3', ciphers: [a]}}",
            "{tls: {ciphers: [b]}}",
        ],
        "    default: deep\n    keys: {tls: {strategy: deep, final: true}}\n",
    )
    .unwrap_err();
    assert!(e.contains("tls is final"), "{e}");
}

// Decision 0108: the data resolved for one endpoint.

fn endpoint() -> Value {
    v("name: web01
address: 10.0.0.1
labels: {role: web, os: debian}
vars: {rack: a, port: 80, up: '../x', nested: '%{env}', list: [1], hidden: '.ssh'}
groups: [web]")
}

#[test]
fn a_layer_path_reads_the_safe_text_of_the_endpoint() {
    let s = endpoint_scope(
        &scope(&[("env", "prod"), ("endpoint.name", "forged")]),
        &endpoint(),
    );
    assert_eq!(s.get("env").map(String::as_str), Some("prod"));
    assert_eq!(s.get("endpoint.name").map(String::as_str), Some("web01"));
    assert_eq!(
        s.get("endpoint.address").map(String::as_str),
        Some("10.0.0.1")
    );
    assert_eq!(
        s.get("endpoint.labels.role").map(String::as_str),
        Some("web")
    );
    assert_eq!(s.get("endpoint.vars.rack").map(String::as_str), Some("a"));
    assert_eq!(s.get("endpoint.vars.port").map(String::as_str), Some("80"));
    // What could leave the directory, nest another %{, or is not text is
    // left out, so a path reading it is an error.
    for gone in [
        "endpoint.vars.up",
        "endpoint.vars.nested",
        "endpoint.vars.list",
        "endpoint.vars.hidden",
        "endpoint.groups",
    ] {
        assert!(!s.contains_key(gone), "{gone}");
    }
}

#[test]
fn a_layer_when_reads_the_endpoint_only_when_there_is_one() {
    let d = doc("spec:
  layers:
    - {name: common, values: {a: 1}}
    - {name: debian, when: \"endpoint.labels.os == 'debian'\", values: {a: 2}}
    - {name: node, path: 'node/%{endpoint.name}.yaml', optional: true}
    - {name: env, when: \"input.env == 'prod'\", values: {b: 1}}
")
    .unwrap();
    let root = Path::new(".");
    let e = endpoint();
    let s = endpoint_scope(&scope(&[("env", "prod")]), &e);
    let names = |d: &DataDocument| d.layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let one = d.concrete_for(root, &s, Some(&e)).unwrap();
    assert_eq!(names(&one), ["common", "debian", "node", "env"]);
    let other = v("name: db01\nlabels: {os: alpine}");
    let s2 = endpoint_scope(&scope(&[("env", "prod")]), &other);
    assert_eq!(
        names(&d.concrete_for(root, &s2, Some(&other)).unwrap()),
        ["common", "node", "env"]
    );
    let err = d
        .concrete(root, &scope(&[("env", "prod")]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("when reads endpoint.*"), "{err}");
    let run = d.without_endpoint_layers();
    assert_eq!(names(&run), ["common", "env"]);
    assert!(run.concrete(root, &scope(&[("env", "prod")])).is_ok());
}

#[test]
fn a_layer_when_reads_no_other_root() {
    for root in ["data.os", "env.HOME", "param.x"] {
        let e = doc(&format!(
            "spec:\n  layers:\n    - {{name: x, when: \"{root} == 'a'\", values: {{a: 1}}}}\n"
        ))
        .unwrap_err();
        assert!(
            e.contains("input.<key> and the endpoint as endpoint.<field>"),
            "{root}: {e}"
        );
    }
}

// Decision 0114: from: layers.

#[test]
fn env_takes_only_the_names_under_its_prefix() {
    let settings = match v("prefix: APP_") {
        Value::Map(m) => m,
        _ => unreachable!(),
    };
    let vars = [
        ("APP_port", "80"),
        ("APP_", "empty name"),
        ("APPX_no", "1"),
        ("HOME", "/root"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()));
    let got = read_env(&settings, vars).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got.get("port"), Some(&Value::String("80".into())));
}

#[test]
fn read_sources_turns_each_from_layer_into_values() {
    let d = doc("spec:
  layers:
    - {name: common, values: {a: 1}}
    - {name: store, from: vault, settings: {path: kv/site}}
")
    .unwrap();
    let mut asked = Vec::new();
    let read = d
        .read_sources(|layer, source, settings| {
            asked.push((layer.to_owned(), source.to_owned(), settings.clone()));
            Ok(match v("b: 2") {
                Value::Map(m) => m,
                _ => unreachable!(),
            })
        })
        .unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "store");
    assert_eq!(asked[0].1, "vault");
    assert!(matches!(&read.layers[1].source, Source::Values(m) if m.contains_key("b")));
    assert_eq!(d.plugin_sources(), ["vault"]);
    // Before it is read, a from layer cannot load.
    assert!(d.loader(Path::new("."), &scope(&[])).is_err());
    // Meridian's own key is refused, and a source's error names the layer.
    let refused = d
        .read_sources(|_, _, _| {
            Ok(match v("meridian: {param: {x: 1}}") {
                Value::Map(m) => m,
                _ => unreachable!(),
            })
        })
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Meridian's own key"), "{refused}");
    let failed = d
        .read_sources(|_, _, _| Err("down".to_owned()))
        .unwrap_err()
        .to_string();
    assert!(
        failed.contains("spec.layers[1] (store): from: vault: down"),
        "{failed}"
    );
}
