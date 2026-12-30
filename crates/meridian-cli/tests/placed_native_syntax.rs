//! Code execution through data, on every target.
//!
//! A value Meridian places from data must reach the tool as text: whatever
//! the data holds, it never becomes an expression, a template tag, a shell
//! substitution or a variable for the tool. This test places one value that
//! holds every target's openings into every text param of every example,
//! the way the host does (Meridian's `${` made `$${`, then the target's
//! declared [`PlacedEscape`]s), compiles it, and reads each file the way that
//! file's tool reads it, asking only: does any of the value open an
//! expression there?
//!
//! A compile may refuse the value instead (a name, a path or a mode cannot
//! hold such text); a refusal is safe. A target where no example carried the
//! value into a file fails, so every target is checked.

#![cfg(unix)]

mod support;

use std::fs;

use meridian_ir::{Bundle, Document, Resolution, Secrets};
use meridian_plugin_testkit::repo_root;
use meridian_value::{PlacedEscape, Value};

use support::emitters;

/// The value, between two markers so it can be found in a file.
const START: &str = "zqA";
const END: &str = "zqZ";
const BODY: &str = concat!(
    "{{ 7*7 }}|{% if 1 %}|{# c #}|${7*7}|$${x}|%{ if 1 }|#{7*7}|$(id)|`id`|$HOME|",
    "%h|<%= 7 %>|@(x)|[concat('a')]|'q'|\"q\"|\\|end"
);

fn payloads() -> Vec<String> {
    vec![
        format!("{START}{BODY}{END}"),
        // ARM reads `[` as an expression only at the start of a value.
        format!("[{START}{BODY}{END}]"),
    ]
}

/// The examples for one target, as `(path, documents)`. Documents that
/// decide by `when` need the condition stage and are left out, as in
/// `conformance.rs`.
fn examples(target: &str) -> Vec<(String, Document)> {
    let mut found = Vec::new();
    for dir in fs::read_dir(repo_root().join("examples")).unwrap() {
        let dir = dir.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        for file in fs::read_dir(&dir).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_none_or(|e| e != "yaml") {
                continue;
            }
            let text = fs::read_to_string(&file).unwrap();
            if !text.lines().any(|l| l == format!("  target: {target}")) {
                continue;
            }
            let Ok(documents) = meridian_ir::parse(&file.display().to_string(), text.as_bytes())
            else {
                continue;
            };
            if documents.len() != 1 || Bundle::new(documents.clone()).validate().is_err() {
                continue;
            }
            let doc = documents.into_iter().next().unwrap();
            if !doc.when().is_empty() || doc.resources().iter().any(|r| !r.when.is_empty()) {
                continue;
            }
            found.push((file.display().to_string(), doc));
        }
    }
    found
}

fn resources_mut(doc: &mut Document) -> &mut Vec<meridian_ir::Resource> {
    match doc {
        Document::Infrastructure(d) => &mut d.spec.resources,
        Document::ResourceSet(d) => &mut d.spec.resources,
    }
}

/// One step into a param: a key of a map or an index of a list.
#[derive(Clone)]
enum Step {
    Key(String),
    Index(usize),
}

/// The path to every string in a value, however deep.
fn strings(value: &Value, at: &mut Vec<Step>, found: &mut Vec<Vec<Step>>) {
    match value {
        Value::String(_) => found.push(at.clone()),
        Value::List(items) => {
            for (i, item) in items.iter().enumerate() {
                at.push(Step::Index(i));
                strings(item, at, found);
                at.pop();
            }
        }
        Value::Map(map) => {
            for (k, v) in map {
                at.push(Step::Key(k.clone()));
                strings(v, at, found);
                at.pop();
            }
        }
        _ => {}
    }
}

fn set(value: &mut Value, path: &[Step], to: Value) {
    match (path.first(), value) {
        (None, value) => *value = to,
        (Some(Step::Key(k)), Value::Map(map)) => set(map.get_mut(k).unwrap(), &path[1..], to),
        (Some(Step::Index(i)), Value::List(items)) => set(&mut items[*i], &path[1..], to),
        _ => unreachable!("the path was read from this value"),
    }
}

fn shown(path: &[Step]) -> String {
    path.iter()
        .map(|s| match s {
            Step::Key(k) => format!(".{k}"),
            Step::Index(i) => format!("[{i}]"),
        })
        .collect()
}

/// The files `target` writes for `doc` with the string at `path` of
/// resource `index` placed from data as `payload`, or `None` when something
/// refuses it.
fn compile(
    target: &dyn meridian_sdk::Emitter,
    doc: &Document,
    index: usize,
    path: &[Step],
    payload: &str,
) -> Option<Vec<(String, String)>> {
    let mut doc = doc.clone();
    let mut params = Value::Map(resources_mut(&mut doc)[index].params.clone());
    set(&mut params, path, Value::String("${{ data.p }}".to_owned()));
    let Value::Map(params) = params else {
        unreachable!()
    };
    resources_mut(&mut doc)[index].params = params;
    let mut data = meridian_ir::Data::new();
    data.insert("p".to_owned(), Value::String(payload.to_owned()));
    let escapes: Vec<PlacedEscape> = target.placed_text();
    let resolution =
        meridian_ir::resolve_for(&doc, &data, &Secrets::declared(&doc), &|_| escapes.clone())
            .ok()?;
    let Resolution::Kept { document, .. } = resolution else {
        return None;
    };
    let graph = match document.as_ref() {
        Document::ResourceSet(rs) => {
            let host = &rs.spec.target_host.as_ref()?.host;
            meridian_ast::ResourceGraph::build(rs, host).ok()?
        }
        Document::Infrastructure(infra) => {
            meridian_ast::ResourceGraph::build_infrastructure(infra).ok()?
        }
    };
    let mut graph = meridian_plugin_host::to_sdk(&graph);
    let acts = meridian_all_targets::target(target.name())
        .map(|t| t.runner().acts())
        .unwrap_or_default();
    meridian_sdk::notify::take_meridian_run(&mut graph, &acts);
    let emitted = target.emit(&graph, &meridian_sdk::Data::new()).ok()?;
    Some(emitted.artifact.files.into_iter().collect())
}

/// Each line of a file the value landed on.
fn landings(content: &str) -> Vec<String> {
    content
        .lines()
        .filter(|line| line.find(START).is_some_and(|at| line[at..].contains(END)))
        .map(str::to_owned)
        .collect()
}

/// The landed value alone, from the start marker to the end marker.
fn value(line: &str) -> &str {
    let start = line.find(START).unwrap();
    let end = line[start..].find(END).unwrap() + start + END.len();
    &line[start..end]
}

/// What comes before the value on its line, without the `[`s the second
/// payload starts with.
fn before(line: &str) -> &str {
    line[..line.find(START).unwrap()].trim_end_matches('[')
}

/// Whether `opening` occurs in `text` with no `escape` directly before it.
/// HCL reads `$${` as text and nothing else: `$$${` is a `$` and the text
/// `${`, as `terraform plan` shows.
fn bare_hcl(text: &str, opening: &str, escape: char) -> bool {
    let mut from = 0;
    while let Some(at) = text[from..].find(opening) {
        let at = from + at;
        if !text[..at].ends_with(escape) {
            return true;
        }
        from = at + opening.len();
    }
    false
}

/// Whether `opening` occurs in `text` without `escape` directly before it,
/// for a tool that reads the escape character as "the next character is
/// text". Runs of it are counted, so `$$${` is an escaped `$` and a live
/// `${`.
fn bare(text: &str, opening: &str, escape: char) -> bool {
    let mut from = 0;
    while let Some(at) = text[from..].find(opening) {
        let at = from + at;
        let run = text[..at]
            .chars()
            .rev()
            .take_while(|&c| c == escape)
            .count();
        if run % 2 == 0 {
            return true;
        }
        from = at + opening.len();
    }
    false
}

/// What is live in one landing, for the file's tool; empty when nothing.
fn live(target: &str, path: &str, line: &str) -> Vec<String> {
    let v = value(line);
    let mut found = Vec::new();
    let mut flag = |what: &str, yes: bool| {
        if yes {
            found.push(what.to_owned());
        }
    };
    match target {
        // Jinja, rendered on the control machine.
        "ansible" => {
            // The playbook is YAML: a single-quoted scalar doubles its quotes.
            let v = if before(line).ends_with('\'') {
                v.replace("''", "'")
            } else {
                v.to_owned()
            };
            let rest = v
                .replace("{{ '{{' }}", "")
                .replace("{{ '{%' }}", "")
                .replace("{{ '{#' }}", "");
            for o in ["{{", "{%", "{#"] {
                flag(o, rest.contains(o));
            }
        }
        // Jinja, rendered on the minion.
        "salt" => {
            let rest = v.replace("{{meridian_brace}}", "");
            for o in ["{{", "{%", "{#"] {
                flag(o, rest.contains(o));
            }
        }
        // HCL template strings: `$${` and `%%{` are text.
        "terraform" | "opentofu" | "vsphere" | "packer" => {
            flag("${", bare_hcl(v, "${", '$'));
            flag("%{", bare_hcl(v, "%{", '%'));
        }
        // Pulumi YAML reads `$$` as `$` and `${` as an interpolation.
        // `type` is a plain string to it, never read as an expression.
        "pulumi" => {
            if !line.trim_start().starts_with("type:") {
                flag("${", bare(v, "${", '$'));
            }
        }
        // An ARM expression is a value that starts with `[`; `[[` is text.
        "arm" => {
            // The JSON string holding the value: an expression starts with
            // one `[` and ends with `]`.
            if path == "template.json" {
                let open = line[..line.find(START).unwrap()].rfind('"').unwrap();
                let mut close = open + 1;
                let bytes = line.as_bytes();
                while close < bytes.len() && !(bytes[close] == b'"' && bytes[close - 1] != b'\\') {
                    close += 1;
                }
                let string = &line[open + 1..close];
                let expression =
                    string.starts_with('[') && !string.starts_with("[[") && string.ends_with(']');
                // Inside an expression the value must be one ARM string
                // literal: in single quotes, each of its own quotes doubled.
                let quoted = before(line).ends_with('\'') && !v.replace("''", "").contains('\'');
                flag(
                    "[",
                    expression && !(open < line.find(START).unwrap() - 1 && quoted),
                );
            }
        }
        // A Bicep string is single-quoted, and `\${` is text in it.
        "bicep" => {
            if path.ends_with(".bicep") {
                flag("${", bare(v, "${", '\\'));
            }
        }
        // Compose interpolation: `$$` is a dollar.
        "docker" if path.ends_with("compose.yaml") => {
            let dollars_ok = v
                .split(|c| c != '$')
                .filter(|run| !run.is_empty())
                .all(|run| run.len() % 2 == 0);
            flag("$", !dollars_ok);
        }
        "docker" => {}
        // A Puppet double-quoted string interpolates `$`; `\$` is text.
        "puppet" | "openvox" => {
            if before(line).ends_with('"') {
                flag("$", bare(v, "$", '\\'));
            }
        }
        // A Ruby single-quoted string interpolates nothing; a
        // double-quoted one interpolates `#{`.
        "chef" => {
            if before(line).ends_with('"') {
                flag("#{", bare(v, "#{", '\\'));
            }
        }
        // PowerShell: a backtick makes the next character text.
        "dsc" => {
            flag("$", bare(v, "$", '`'));
        }
        // systemd expands `%` specifiers and `$` variables; `%%` and `$$`
        // are text.
        "podman" => {
            for (o, e) in [("%", '%'), ("$", '$')] {
                let runs_ok = v
                    .split(|c: char| c != e)
                    .filter(|run| !run.is_empty())
                    .all(|run| run.len() % 2 == 0);
                flag(o, !runs_ok);
            }
        }
        // A command cloud-init runs is a shell word: single-quoted, so
        // nothing in it expands.
        "cloud-init" => {
            let trimmed = line.trim_start();
            if trimmed.starts_with("- ") && !trimmed.starts_with("- name") {
                flag("shell", !before(line).ends_with('\''));
            }
        }
        // Go templates under `templates/`; values and Chart.yaml are data.
        "helm" => {
            if path.contains("templates/") {
                // A Go raw string: {{ `{{` }} renders the text {{.
                flag("{{", v.replace("{{ `{{` }}", "").contains("{{"));
            }
        }
        // A template body is a consul-template. Nomad's `${name}` reads
        // only the task's own environment and node attributes, and has no
        // escape; it runs nothing.
        "nomad" => {
            if line.trim_start().starts_with("\"EmbeddedTmpl\"") {
                let v = v.replace("\\\"", "\"");
                flag("{{", v.replace("{{ \"{{\" }}", "").contains("{{"));
            } else {
                flag(
                    "{{ \"{{\" }} outside a template",
                    v.contains("{{ \\\"{{\\\" }}"),
                );
            }
        }
        // JSON and YAML read by Meridian's runner or the tool as data.
        "kubernetes" | "cloudformation" | "hyperv" => {}
        other => found.push(format!("no reading is written down for target {other}")),
    }
    found
}

/// Places a target's tool reads expressions in, which the value must have
/// reached for the target to count as checked: a file path or a line holding
/// the text.
const MUST_REACH: &[(&str, &str)] = &[
    ("helm", "templates/"),
    ("nomad", "\"EmbeddedTmpl\""),
    ("arm", "template.json"),
    ("bicep", "main.bicep"),
    ("docker", "compose.yaml"),
    ("cloud-init", "- "),
];

#[test]
fn what_data_places_never_opens_an_expression_on_any_target() {
    let mut failures = Vec::new();
    for target in emitters() {
        let name = target.name().to_owned();
        let mut carried = 0;
        let mut reached: Vec<&str> = Vec::new();
        for (path, doc) in examples(&name) {
            for index in 0..doc.resources().len() {
                let mut texts = Vec::new();
                strings(
                    &Value::Map(doc.resources()[index].params.clone()),
                    &mut Vec::new(),
                    &mut texts,
                );
                for at in texts {
                    let param = shown(&at);
                    for payload in payloads() {
                        let Some(files) = compile(target.as_ref(), &doc, index, &at, &payload)
                        else {
                            continue;
                        };
                        for (file, content) in &files {
                            for line in landings(content) {
                                carried += 1;
                                for (t, place) in MUST_REACH {
                                    if *t == name
                                        && (file.contains(place)
                                            || line.trim_start().starts_with(place))
                                    {
                                        reached.push(place);
                                    }
                                }
                                let live = live(&name, file, &line);
                                if !live.is_empty() {
                                    failures.push(format!(
                                        "{name}: {path}: resource {:?} param {param:?}: \
                                         {file}: {} is live in: {line}",
                                        doc.resources()[index].id,
                                        live.join(", ")
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        for (t, place) in MUST_REACH {
            if *t == name && !reached.contains(place) {
                failures.push(format!(
                    "{name}: no example carried the value to {place}, so it was not checked"
                ));
            }
        }
        if carried == 0 {
            failures.push(format!(
                "{name}: no example carried the value into a file, so nothing was checked"
            ));
        }
    }
    failures.dedup();
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
