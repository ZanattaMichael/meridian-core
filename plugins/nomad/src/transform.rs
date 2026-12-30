//! Stage one: each resource becomes a job, or is refused.
//!
//! Nomad decodes a job with Go's JSON decoder, which drops any field it does
//! not know and matches names regardless of case. So every field name is
//! checked here, against the job specification in [`crate::fields`], down to
//! the last struct the specification declares, and must be spelled as Nomad
//! spells it. A value the specification leaves open (a driver's `Config`,
//! `Meta`, `Env`) is passed through as written.

use std::collections::BTreeMap;

use meridian_sdk::expr::{self, Part};
use meridian_sdk::rules;
use meridian_sdk::{holds_secret, CompileError, Resource, ResourceGraph, Value};

use crate::fields::STRUCTS;
use crate::{refuse, refuse_at, Job, Jobs, OutputPart};

/// What a field of the job specification holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// A value passed through unchecked.
    Free,
    /// One struct of the specification.
    Struct(&'static str),
    /// A list of them.
    List(&'static str),
    /// A map of name to one of them.
    Map(&'static str),
}

/// Fields of `Job` that the server sets and a job file does not.
const SERVER_SET: &[&str] = &[
    "CreateIndex",
    "DispatchIdempotencyToken",
    "Dispatched",
    "JobModifyIndex",
    "ModifyIndex",
    "NomadTokenID",
    "ParentID",
    "Payload",
    "Stable",
    "Status",
    "StatusDescription",
    "Stop",
    "SubmitTime",
    "Version",
    "VersionTag",
];

/// The Nomad objects a later version may give a type, refused by name.
const NOT_YET: &[(&str, &str)] = &[
    (
        "namespace",
        "a namespace is cluster set-up that needs a management token; create it outside the \
         document and name it with the job's `Namespace`",
    ),
    (
        "variable",
        "a variable can hold a secret and needs its own handling first; a job's template can \
         still read a variable that exists",
    ),
    (
        "volume",
        "a volume must exist before it is registered, and its name, type, plugin and node \
         cannot change, so a re-apply cannot converge it",
    ),
];

fn fields_of(name: &str) -> &'static [(&'static str, Shape)] {
    STRUCTS
        .iter()
        .find(|(struct_name, _)| *struct_name == name)
        .map_or(&[], |(_, fields)| fields)
}

/// The fields a job document may set, sorted.
pub(crate) fn job_fields() -> impl Iterator<Item = &'static (&'static str, Shape)> {
    fields_of("Job")
        .iter()
        .filter(|(name, _)| !SERVER_SET.contains(name))
}

/// The graph with each job's `ID` set to its resource id where the document
/// gives none.
pub(crate) fn with_ids(graph: &ResourceGraph) -> ResourceGraph {
    let mut graph = graph.clone();
    for r in &mut graph.resources {
        if r.r#type == "job" && !r.params.contains_key("ID") {
            r.params
                .insert("ID".to_owned(), Value::String(r.id.clone()));
        }
    }
    graph
}

pub(crate) fn transform(graph: &ResourceGraph) -> Result<Jobs, CompileError> {
    let mut jobs = Jobs::default();
    for r in &graph.resources {
        jobs.jobs.push(job(r)?);
    }
    for output in &graph.outputs {
        let fail = |msg: String| {
            refuse_at(
                "",
                &output.pos,
                &rules::INVALID_REFERENCE,
                format!("output {:?}: {msg}", output.name),
            )
        };
        let mut parts = Vec::new();
        for part in expr::parse(&output.value).map_err(&fail)? {
            match part {
                Part::Text(text) => parts.push(OutputPart::Text(text)),
                Part::Expr(expression) => {
                    let (name, path) = expr::head(&expression);
                    let Some(index) = jobs.jobs.iter().position(|j| j.id == name) else {
                        return Err(fail(format!(
                            "${{{expression}}} refers to {name:?}, which is not a job in this \
                             document"
                        )));
                    };
                    if !path.starts_with('.') || !is_status_path(path) {
                        return Err(fail(format!(
                            "${{{expression}}} must be a path into the job's status, of fields \
                             and indexes, such as ${{{name}.LatestDeployment.Status}} or \
                             ${{{name}.Allocations[0].NodeName}}"
                        )));
                    }
                    parts.push(OutputPart::Read {
                        job: index,
                        path: path.to_owned(),
                    });
                }
            }
        }
        jobs.outputs.push((output.name.clone(), parts));
    }
    Ok(jobs)
}

/// `.Field`, `.Field[0]` and so on: the only paths the runner reads.
pub(crate) fn is_status_path(path: &str) -> bool {
    steps(path).is_some()
}

/// One step of a status path.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step<'a> {
    Field(&'a str),
    Index(usize),
}

/// The steps of a path such as `.Allocations[0].NodeName`, or `None` when
/// it is not one.
pub(crate) fn steps(path: &str) -> Option<Vec<Step<'_>>> {
    let mut out = Vec::new();
    let mut rest = path;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            let end = after.find(['.', '[']).unwrap_or(after.len());
            let field = &after[..end];
            if field.is_empty() || !field.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            out.push(Step::Field(field));
            rest = &after[end..];
        } else {
            let after = rest.strip_prefix('[')?;
            let end = after.find(']')?;
            out.push(Step::Index(after[..end].parse().ok()?));
            rest = &after[end + 1..];
        }
    }
    (!out.is_empty()).then_some(out)
}

/// How a `{{` placed from data reaches a job: a consul-template expression
/// that renders the text `{{`.
pub(crate) const PLACED_BRACES: &str = "{{ \"{{\" }}";

/// The job's params with each placed `{{` written back as the text it is,
/// everywhere but a template body, which is the one place Nomad reads `{{`.
/// A template with its own `LeftDelim` does not read `{{` either, so its body
/// gets the text back too; what opens its expressions is the author's
/// choice, and the target's page says data must not hold it.
fn placed_braces(value: &Value, key: &str, template: bool) -> Value {
    match value {
        Value::String(s) if !(template && key == "EmbeddedTmpl") => {
            Value::String(s.replace(PLACED_BRACES, "{{"))
        }
        Value::List(items) => Value::List(
            items
                .iter()
                .map(|v| placed_braces(v, key, template))
                .collect(),
        ),
        Value::Map(map) => {
            let template = !map
                .get("LeftDelim")
                .is_some_and(|d| !matches!(d, Value::String(s) if s.is_empty() || s == "{{"));
            Value::Map(
                map.iter()
                    .map(|(k, v)| (k.clone(), placed_braces(v, k, template)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

fn job(r: &Resource) -> Result<Job, CompileError> {
    if r.r#type != "job" {
        let why = NOT_YET
            .iter()
            .find(|(name, _)| *name == r.r#type)
            .map_or_else(
                || "this target cannot express it".to_owned(),
                |(_, why)| format!("this target does not manage one yet: {why}"),
            );
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_RESOURCE_TYPE,
            format!("has the type {:?}, and {why} (supported: job)", r.r#type),
        ));
    }
    if !r.runtime_when.is_empty() {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_RUNTIME_CONDITION,
            format!(
                "has the runtime condition {:?}, and Nomad evaluates nothing on a node while \
                 registering a job; use a job `Constraints` entry",
                r.runtime_when
            ),
        ));
    }
    match r.state.as_str() {
        "" | "present" => {}
        other => {
            return Err(refuse(
                r,
                &rules::UNSUPPORTED_STATE,
                format!(
                    "has the state {other:?} (supported: present); this target does not stop or \
                     purge jobs yet"
                ),
            ))
        }
    }
    if let Some((key, _)) = r.params.iter().find(|(_, v)| holds_secret(v)) {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_SECRET_PLACE,
            format!(
                "param {key:?} holds a secret, and a job specification is stored by Nomad for \
                 every reader of the job to see; give the task the secret from Nomad Variables \
                 or Vault through a template"
            ),
        ));
    }
    if let Some(field) = r.params.keys().find(|k| SERVER_SET.contains(&k.as_str())) {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_PARAM,
            format!("has the param {field:?}, which the Nomad server sets and a job file does not"),
        ));
    }
    check_struct(r, "Job", &r.params, "")?;
    if !r.params.contains_key("TaskGroups") {
        return Err(refuse(
            r,
            &rules::MISSING_PARAM,
            "needs the param \"TaskGroups\", the job's groups and their tasks".to_owned(),
        ));
    }
    let text = |name: &str| -> Result<String, CompileError> {
        match r.params.get(name) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(other) => Err(refuse(
                r,
                &rules::INVALID_PARAM,
                format!(
                    "has the param {name:?} as {}, and it must be text",
                    other.describe()
                ),
            )),
        }
    };
    Ok(Job {
        id: r.id.clone(),
        job_id: text("ID")?,
        namespace: text("Namespace")?,
        region: text("Region")?,
        body: match placed_braces(&Value::Map(r.params.clone()), "", true) {
            Value::Map(body) => body,
            _ => unreachable!("a map is given back as a map"),
        },
        pos: r.pos.clone(),
    })
}

/// Checks every key of `map` against the fields of `struct_name`, and each
/// value against its field's shape. `at` is where the map is, for messages.
fn check_struct(
    r: &Resource,
    struct_name: &str,
    map: &BTreeMap<String, Value>,
    at: &str,
) -> Result<(), CompileError> {
    let fields = fields_of(struct_name);
    for (key, value) in map {
        let here = if at.is_empty() {
            key.clone()
        } else {
            format!("{at}.{key}")
        };
        let Some((_, shape)) = fields.iter().find(|(name, _)| name == key) else {
            let hint = fields
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map_or_else(
                    || format!("a {struct_name} takes: {}", names(fields)),
                    |(name, _)| format!("Nomad spells it {name:?}"),
                );
            return Err(refuse(
                r,
                &rules::UNSUPPORTED_PARAM,
                format!(
                    "has {here:?}, which Nomad's job specification does not have, and Nomad would \
                     drop it without a word ({hint})"
                ),
            ));
        };
        check_value(r, *shape, value, &here)?;
    }
    Ok(())
}

fn check_value(r: &Resource, shape: Shape, value: &Value, at: &str) -> Result<(), CompileError> {
    let wrong = |wanted: &str| {
        refuse(
            r,
            &rules::INVALID_PARAM,
            format!(
                "has {at:?} as {}, and it must be {wanted}",
                value.describe()
            ),
        )
    };
    match (shape, value) {
        (_, Value::Null) | (Shape::Free, _) => Ok(()),
        (Shape::Struct(inner), Value::Map(map)) => check_struct(r, inner, map, at),
        (Shape::Struct(inner), _) => Err(wrong(&format!("a mapping (a {inner})"))),
        (Shape::List(inner), Value::List(items)) => {
            for (i, item) in items.iter().enumerate() {
                check_value(r, Shape::Struct(inner), item, &format!("{at}[{i}]"))?;
            }
            Ok(())
        }
        (Shape::List(inner), _) => Err(wrong(&format!("a list of {inner}"))),
        (Shape::Map(inner), Value::Map(map)) => {
            for (key, item) in map {
                check_value(r, Shape::Struct(inner), item, &format!("{at}.{key}"))?;
            }
            Ok(())
        }
        (Shape::Map(inner), _) => Err(wrong(&format!("a mapping of name to {inner}"))),
    }
}

fn names(fields: &[(&str, Shape)]) -> String {
    fields
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ")
}
