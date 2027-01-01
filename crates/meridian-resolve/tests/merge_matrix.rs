//! The merge, thoroughly (owner, 2026-12-30: "thoroughly tested with unit
//! tests ... merge multiple configuration documents or templates together
//! without issues"). Every strategy against every kind of value, every
//! directive with every strategy, many layers at once, and generated
//! layers checked for what must always hold.

use std::path::Path;

use meridian_ir::{parse_value, Value};
use meridian_resolve::*;

fn v(yaml: &str) -> Value {
    parse_value("literal", yaml.as_bytes()).unwrap()
}

/// Merges inline `layers` (each a YAML mapping) under `merge`.
fn merged(layers: &[&str], merge: &str) -> Result<Data, String> {
    let layers: Vec<String> = layers
        .iter()
        .enumerate()
        .map(|(i, values)| format!("    - {{name: l{i}, values: {values}}}\n"))
        .collect();
    let text = format!(
        "apiVersion: meridian/v1\nkind: Data\nmetadata: {{name: m}}\nspec:\n  layers:\n{}  merge:\n{merge}",
        layers.concat()
    );
    let d = DataDocument::parse("data.yaml", text.as_bytes()).map_err(|e| e.to_string())?;
    let loader = d
        .loader(Path::new("."), &Scope::new())
        .map_err(|e| e.to_string())?;
    resolve(&d.hierarchy, &Scope::new(), &loader)
        .map(|r| r.data)
        .map_err(|e| e.to_string())
}

fn rule(strategy: &str) -> String {
    match strategy {
        "mergeByKey" => "    keys: {x: {strategy: mergeByKey, key: id}}\n".to_owned(),
        s => format!("    keys: {{x: {{strategy: {s}}}}}\n"),
    }
}

/// Each strategy, each pair of kinds: what `x` becomes when layer 0 gives
/// `farther` and layer 1 gives `nearer`.
#[test]
fn every_strategy_against_every_kind_of_value() {
    let cases: &[(&str, &str, &str, &str)] = &[
        // strategy, farther, nearer, result ("!" starts an expected error)
        ("replace", "{a: 1, b: 2}", "{a: 3}", "{a: 3}"),
        ("replace", "[1, 2]", "[3]", "[3]"),
        ("replace", "1", "2", "2"),
        ("replace", "1", "null", "null"),
        ("replace", "{a: 1}", "[1]", "[1]"),
        (
            "deep",
            "{a: 1, b: {c: 1, d: 1}}",
            "{b: {c: 2}}",
            "{a: 1, b: {c: 2, d: 1}}",
        ),
        ("deep", "[1, 2]", "[3]", "[3]"),
        ("deep", "x", "y", "y"),
        ("deep", "{a: 1}", "null", "null"),
        ("deep", "{a: 1}", "[1]", "[1]"),
        ("deep", "[1]", "{a: 1}", "{a: 1}"),
        ("append", "[1, 2]", "[2, 3]", "[1, 2, 2, 3]"),
        ("append", "{a: [1]}", "{a: [2], b: 1}", "{a: [1, 2], b: 1}"),
        ("append", "1", "2", "2"),
        ("append", "null", "[1]", "[1]"),
        ("prepend", "[1, 2]", "[3]", "[3, 1, 2]"),
        ("prepend", "{a: [1]}", "{a: [2]}", "{a: [2, 1]}"),
        ("prepend", "x", "y", "y"),
        (
            "mergeByKey",
            "[{id: a, v: 1, w: 1}, {id: b, v: 1}]",
            "[{id: a, v: 2}, {id: c, v: 3}]",
            "[{id: a, v: 2, w: 1}, {id: b, v: 1}, {id: c, v: 3}]",
        ),
        ("mergeByKey", "[{id: a}]", "[{v: 1}]", "!"),
        ("mergeByKey", "x", "y", "y"),
        ("forbid", "1", "2", "!x is set by layer l0 and by layer l1"),
        (
            "forbid",
            "{a: 1}",
            "{a: 1}",
            "!x is set by layer l0 and by layer l1",
        ),
    ];
    for (strategy, farther, nearer, want) in cases {
        let got = merged(
            &[&format!("{{x: {farther}}}"), &format!("{{x: {nearer}}}")],
            &rule(strategy),
        );
        match (want.strip_prefix('!'), got) {
            (Some(expected), Err(e)) => {
                assert!(e.contains(expected), "{strategy} {farther} {nearer}: {e}")
            }
            (Some(_), Ok(d)) => panic!("{strategy} {farther} {nearer}: gave {:?}", d.get("x")),
            (None, Ok(d)) => assert_eq!(d["x"], v(want), "{strategy} {farther} {nearer}"),
            (None, Err(e)) => panic!("{strategy} {farther} {nearer}: {e}"),
        }
    }
}

/// Each directive under each strategy that merges.
#[test]
fn every_directive_under_every_strategy() {
    for strategy in ["replace", "deep", "append", "prepend", "mergeByKey"] {
        let r = rule(strategy);
        let farther = "{x: [{id: a, v: 1}], y: keep}";
        let d = merged(&[farther, "{x: {$replace: [{id: z}]}}"], &r).unwrap();
        assert_eq!(d["x"], v("[{id: z}]"), "{strategy} $replace");
        let d = merged(&[farther, "{x: {$unset: true}}"], &r).unwrap();
        assert!(
            !d.contains_key("x") && d["y"] == v("keep"),
            "{strategy} $unset"
        );
        let d = merged(&[farther, "{x: {$append: [{id: b}]}}"], &r).unwrap();
        assert_eq!(d["x"], v("[{id: a, v: 1}, {id: b}]"), "{strategy} $append");
        let d = merged(&[farther, "{x: {$prepend: [{id: b}]}}"], &r).unwrap();
        assert_eq!(d["x"], v("[{id: b}, {id: a, v: 1}]"), "{strategy} $prepend");
        let e = merged(&[farther, "{x: {$append: 3}}"], &r).unwrap_err();
        assert!(e.contains("$append wraps a list"), "{strategy}: {e}");
    }
}

#[test]
fn a_directive_in_the_first_layer_and_inside_a_list_is_taken_out() {
    let d = merged(
        &["{x: {$replace: [1]}, y: {$unset: true}}"],
        "    keys: {}\n",
    )
    .unwrap();
    assert_eq!(d["x"], v("[1]"));
    assert!(!d.contains_key("y"));
    let d = merged(
        &["{x: [1]}", "{x: [{$replace: 2}]}"],
        "    keys: {x: {strategy: append}}\n",
    )
    .unwrap();
    assert_eq!(d["x"], v("[1, 2]"));
}

#[test]
fn a_mapping_that_only_looks_like_a_directive_is_data() {
    let d = merged(
        &["{x: {$replace: 1, other: 2}, y: {$replaced: 1}, z: {replace: 1}}"],
        "    default: deep\n",
    )
    .unwrap();
    assert_eq!(d["x"], v("{$replace: 1, other: 2}"));
    assert_eq!(d["y"], v("{$replaced: 1}"));
    assert_eq!(d["z"], v("{replace: 1}"));
}

#[test]
fn many_layers_merge_in_order_each_by_its_rule() {
    let layers = [
        "{packages: [curl], nginx: {port: 80, workers: 2}, users: [{name: ann, shell: sh}], tier: a}",
        "{packages: [vim], nginx: {port: 8080}, users: [{name: bob}], tier: b}",
        "{packages: [curl, git], nginx: {tls: {on: true}}, users: [{name: ann, shell: bash}]}",
        "{nginx: {tls: {cert: x}}, path: [/b]}",
        "{path: [/a], tier: e, nginx: {workers: {$unset: true}}}",
    ];
    let d = merged(
        &layers,
        "    default: replace\n    keys:\n      packages: {strategy: append, unique: true}\n      \
         nginx: {strategy: deep}\n      users: {strategy: mergeByKey, key: name}\n      \
         path: {strategy: prepend}\n",
    )
    .unwrap();
    assert_eq!(d["packages"], v("[curl, vim, git]"));
    assert_eq!(d["nginx"], v("{port: 8080, tls: {on: true, cert: x}}"));
    assert_eq!(d["users"], v("[{name: ann, shell: bash}, {name: bob}]"));
    assert_eq!(d["path"], v("[/a, /b]"));
    assert_eq!(d["tier"], v("e"));
}

#[test]
fn unique_compares_whole_items_or_the_key() {
    let d = merged(
        &["{x: [{a: 1}, 1, '1', true]}", "{x: [{a: 1}, 1, 2]}"],
        "    keys: {x: {strategy: append, unique: true}}\n",
    )
    .unwrap();
    assert_eq!(d["x"], v("[{a: 1}, 1, '1', true, 2]"));
    let d = merged(
        &["{x: [{n: a, v: 1}]}", "{x: [{n: a, v: 2}, {n: b}]}"],
        "    keys: {x: {strategy: append, unique: true, key: n}}\n",
    )
    .unwrap();
    assert_eq!(d["x"], v("[{n: a, v: 1}, {n: b}]"));
    let e = merged(
        &["{x: [{v: 1}]}"],
        "    keys: {x: {strategy: append, unique: true, key: n}}\n",
    )
    .unwrap_err();
    assert!(e.contains("x"), "{e}");
}

#[test]
fn sort_by_puts_numbers_before_text_and_keeps_ties_in_order() {
    let d = merged(
        &[
            "{x: [{p: b, n: 1}, {p: 2, n: 2}]}",
            "{x: [{p: 1, n: 3}, {p: a, n: 4}, {p: 2, n: 5}]}",
        ],
        "    keys: {x: {strategy: append, sortBy: p}}\n",
    )
    .unwrap();
    let order: Vec<Value> = d["x"]
        .as_list()
        .unwrap()
        .iter()
        .map(|i| i.as_map().unwrap()["n"].clone())
        .collect();
    assert_eq!(Value::List(order), v("[3, 2, 5, 4, 1]"));
}

/// A tiny generator, so the checks below need no extra crate and give the
/// same layers on every run.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn value(&mut self, depth: usize) -> Value {
        let keys = ["a", "b", "c", "$replace", "$unset", "$append"];
        match if depth > 3 {
            self.pick(4)
        } else {
            self.pick(7)
        } {
            0 => Value::Null,
            1 => Value::Int(self.pick(5) as i64),
            2 => {
                Value::String(["x", "y", "${{ data.z }}", "{{ id }}"][self.pick(4) as usize].into())
            }
            3 => Value::Bool(self.pick(2) == 0),
            4 | 5 => Value::Map(
                (0..self.pick(4))
                    .map(|_| {
                        (
                            keys[self.pick(6) as usize].to_owned(),
                            self.value(depth + 1),
                        )
                    })
                    .collect(),
            ),
            _ => Value::List((0..self.pick(4)).map(|_| self.value(depth + 1)).collect()),
        }
    }
    fn layer(&mut self) -> Data {
        (0..1 + self.pick(4))
            .map(|_| {
                (
                    ["a", "b", "c"][self.pick(3) as usize].to_owned(),
                    self.value(0),
                )
            })
            .collect()
    }
}

fn hierarchy(rules: &str) -> DataDocument {
    DataDocument::parse(
        "d",
        format!(
            "apiVersion: meridian/v1\nkind: Data\nmetadata: {{name: g}}\nspec:\n  layers: \
             [{{name: a, path: a.yaml}}]\n  merge:\n{rules}"
        )
        .as_bytes(),
    )
    .unwrap()
}

fn run(h: &Hierarchy, layers: &[Data]) -> Result<Data, String> {
    let mut h = h.clone();
    h.paths = (0..layers.len()).map(|i| format!("l{i}")).collect();
    let loader = MapLoader(
        layers
            .iter()
            .enumerate()
            .map(|(i, layer)| (format!("l{i}"), layer.clone()))
            .collect(),
    );
    resolve(&h, &Scope::new(), &loader)
        .map(|r| r.data)
        .map_err(|e| e.to_string())
}

/// Whatever the layers hold, the merge gives a result or an error; it never
/// panics, and the same layers always give the same answer.
#[test]
fn generated_layers_never_panic_and_always_agree() {
    let rule_sets = [
        "    default: replace\n",
        "    default: deep\n",
        "    default: append\n",
        "    default: prepend\n",
        "    default: deep\n    keys:\n      a: {strategy: append, unique: true, sortBy: a}\n      \
         b: {strategy: mergeByKey, key: a}\n      'c.*': {strategy: prepend}\n",
        "    default: deep\n    keys:\n      a: {strategy: deep, nulls: remove}\n      'b.a': {final: true}\n",
    ];
    let mut g = Gen(0x9e37_79b9_7f4a_7c15);
    for rules in rule_sets {
        let h = hierarchy(rules).hierarchy;
        for _ in 0..400 {
            let layers: Vec<Data> = (0..1 + g.pick(5)).map(|_| g.layer()).collect();
            let first = std::panic::catch_unwind(|| run(&h, &layers));
            let first = first.unwrap_or_else(|_| panic!("panicked on {layers:?} under {rules}"));
            assert_eq!(first, run(&h, &layers), "{layers:?}");
            // No directive survives into the result. A mapping that holds a
            // `$` key beside others is data, and may keep it.
            let mixed = layers.iter().any(|l| mixed_dollar(&Value::Map(l.clone())));
            if let (Ok(data), false) = (&first, mixed) {
                assert!(
                    !holds_directive(&Value::Map(data.clone())),
                    "{layers:?} -> {data:?}"
                );
            }
        }
    }
}

fn mixed_dollar(value: &Value) -> bool {
    match value {
        Value::Map(m) => {
            (m.len() > 1 && m.keys().any(|k| k.starts_with('$'))) || m.values().any(mixed_dollar)
        }
        Value::List(l) => l.iter().any(mixed_dollar),
        _ => false,
    }
}

fn holds_directive(value: &Value) -> bool {
    match value {
        Value::Map(m) if m.len() == 1 => {
            let k = m.keys().next().unwrap();
            ["$replace", "$unset", "$append", "$prepend"].contains(&k.as_str())
                || m.values().any(holds_directive)
        }
        Value::Map(m) => m.values().any(holds_directive),
        Value::List(l) => l.iter().any(holds_directive),
        _ => false,
    }
}

/// `replace` gives the nearest layer's value of each key, and `unique`
/// leaves no item twice, whatever the layers.
#[test]
fn generated_layers_keep_replace_and_unique_promises() {
    let mut g = Gen(42);
    let replace = hierarchy("    default: replace\n").hierarchy;
    let unique =
        hierarchy("    default: append\n    keys: {a: {strategy: append, unique: true}}\n")
            .hierarchy;
    for _ in 0..400 {
        let layers: Vec<Data> = (0..1 + g.pick(5))
            .map(|_| g.layer())
            .map(|l| {
                l.into_iter()
                    .filter(|(_, v)| !holds_directive(v))
                    .collect::<Data>()
            })
            .collect();
        let data = run(&replace, &layers).unwrap();
        for key in ["a", "b", "c"] {
            let nearest = layers.iter().rev().find_map(|l| l.get(key));
            assert_eq!(data.get(key), nearest, "{key} in {layers:?}");
        }
        let lists: Vec<Data> = layers
            .iter()
            .map(|l| {
                l.iter()
                    .filter(|(k, v)| *k == "a" && matches!(v, Value::List(_)))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .collect();
        if let Ok(data) = run(&unique, &lists) {
            if let Some(Value::List(items)) = data.get("a") {
                let mut seen: Vec<String> = Vec::new();
                for item in items {
                    let c = item.canonical();
                    assert!(!seen.contains(&c), "{c} twice in {items:?}");
                    seen.push(c);
                }
            }
        }
    }
}

/// Deep merge is the same whether the layers come at once or a merged
/// result is merged again: merge(a, b, c) == merge(merge(a, b), c).
#[test]
fn generated_deep_merges_group_either_way() {
    let mut g = Gen(7);
    let deep = hierarchy("    default: deep\n").hierarchy;
    for _ in 0..400 {
        let plain = |g: &mut Gen| -> Data {
            g.layer()
                .into_iter()
                .filter(|(_, v)| !holds_directive(v))
                .collect()
        };
        let (a, b, c) = (plain(&mut g), plain(&mut g), plain(&mut g));
        let at_once = run(&deep, &[a.clone(), b.clone(), c.clone()]).unwrap();
        let ab = run(&deep, &[a, b]).unwrap();
        assert_eq!(at_once, run(&deep, &[ab, c]).unwrap());
    }
}
