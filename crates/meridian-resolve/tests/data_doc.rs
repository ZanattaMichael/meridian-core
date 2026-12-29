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
    assert_eq!(h.keys["c"].strategy, Some(Strategy::UniqueArrayMerge));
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
        ("spec: {layers: [{name: a, values: {x: 1}, optional: true}]}", "a values layer is always there"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {strategy: deep, unique: true}}}}", "unique and key go with strategy append"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {keys: {x: {strategy: append, key: id}}}}", "goes with unique: true"),
        ("spec: {layers: [{name: a, path: a.yaml}], merge: {default: sideways}}", "unknown strategy \"sideways\""),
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
