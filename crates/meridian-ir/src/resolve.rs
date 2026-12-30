//! The resolve stage: everything in a document that Meridian decides before
//! a plugin sees it.
//!
//! In order: the document's variables and named conditions are worked out,
//! `spec.when` keeps or skips the document, every `when` on a resource, an
//! edge or an output is decided, and every interpolation is placed. What
//! comes out holds no condition and no interpolation, so a target compiles
//! plain declarations and cannot decide any of this differently from the
//! next target.
//!
//! [`check`] is the half of this that needs no data, and is what
//! `meridian validate` runs: every expression reads, every name is one this
//! place can read, every `var.<name>` and `cond.<name>` is declared, and no
//! two of them read each other in a circle.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use meridian_expr::{has_interpolation, Expr, Names, Scope, Template};
use meridian_secret::{Masker, SecretTable, SecretValue};
use meridian_value::{PlacedEscape, SecretRef, Value};

use crate::condition::{self, Data};
use crate::error::{Error, ErrorList, Position};
use crate::types::{Document, Output, Secret, TARGET_HOST_FROM_INLINE};

/// Something a false condition took out of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    /// What was removed, as a reader would name it: `resource "cert"`.
    pub subject: String,
    /// The condition that was false, as written.
    pub condition: String,
}

/// What resolving a document gives.
#[derive(Clone, Debug, PartialEq)]
pub enum Resolution {
    /// The document, holding only what will be compiled, and what its
    /// conditions removed on the way.
    Kept {
        document: Box<Document>,
        removed: Vec<Removed>,
    },
    /// `spec.when` was false: the document is not part of this run.
    Skipped { condition: String },
}

/// The secrets a document reads, for one run of one stage.
///
/// A document's values hold only which secret is meant; the secrets are in
/// the table here. Dropping this wipes every one of them, so it lives exactly
/// as long as the stage that needs them.
#[derive(Debug)]
pub struct Secrets {
    table: Arc<SecretTable>,
    values: BTreeMap<String, Value>,
}

impl Secrets {
    /// The document's secrets by name, none of them fetched. This is all
    /// `validate` and `compile` ever have: a secret used in a value is
    /// described, as `(secret name)`, and one a condition must decide on is
    /// an error that says a secret is not fetched there.
    pub fn declared(doc: &Document) -> Secrets {
        let table = Arc::new(SecretTable::new());
        let values = doc
            .secrets()
            .iter()
            .map(|s| (s.name.clone(), Value::Secret(table.declare(&s.name))))
            .collect();
        Secrets { table, values }
    }

    /// Gives the secret `name` its value, fetched just now.
    pub fn hold(&mut self, name: &str, value: SecretValue) {
        match self.values.get(name) {
            Some(Value::Secret(at)) => {
                self.table.hold(*at, value);
            }
            _ => {
                let at = self.table.insert(value);
                self.values.insert(name.to_owned(), Value::Secret(at));
            }
        }
    }

    /// Records that the optional secret `name` was not found: it reads as
    /// null.
    pub fn absent(&mut self, name: &str) {
        self.values.insert(name.to_owned(), Value::Null);
    }

    /// The names of the fetched secrets whose memory the operating system
    /// would not lock, so that they may reach swap. Usually none.
    pub fn unlocked(&self) -> Vec<String> {
        self.values
            .iter()
            .filter(|(_, value)| match value {
                Value::Secret(at) => self
                    .table
                    .with(*at, |held| !held.protection().locked)
                    .unwrap_or(false),
                _ => false,
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// A filter for what a tool prints, holding every secret fetched so far
    /// in each form a tool is likely to print it. A secret too short to
    /// search for is left out.
    pub fn masker(&self) -> Masker {
        let mut masker = Masker::new();
        for value in self.values.values() {
            if let Value::Secret(at) = value {
                // One that is not fetched has nothing to search for.
                let _ = self.table.with(*at, |held| masker.add(held));
            }
        }
        masker
    }

    /// The table the values point into.
    pub fn table(&self) -> &Arc<SecretTable> {
        &self.table
    }

    /// Each declared secret's name and the slot that stands for it. An
    /// optional secret that was not found has no slot and is left out.
    pub fn names(&self) -> Vec<(String, SecretRef)> {
        self.values
            .iter()
            .filter_map(|(name, value)| match value {
                Value::Secret(at) => Some((name.clone(), *at)),
                _ => None,
            })
            .collect()
    }
}

impl Drop for Secrets {
    fn drop(&mut self) {
        // Values made from these may still be about, in a report or a plan;
        // they name slots that now hold nothing.
        self.table.wipe_all();
    }
}

/// The names an expression in a document can read.
pub(crate) fn names() -> Names {
    Names::new()
        .allow("data")
        .allow("param")
        .allow("var")
        .allow("cond")
        .allow("secret")
        .allow(RESERVED_DATA_KEY)
        .allow("endpoint")
        .refuse(
            "facts",
            "facts are not available: Meridian does not gather facts from a node yet, so a \
             condition can only read data.<key>. To decide on the node while applying, use \
             runtimeWhen on a target that supports it",
        )
        .hint(
            "an expression reads data.<key>, param.<name>, var.<name>, cond.<name>, \
             secret.<name> or meridian.run.id; text is quoted",
        )
}

/// The names a `forEach` can read: everything but `each`, which it gives.
fn names_outside_each() -> Names {
    names()
}

/// The data key Meridian keeps for itself. `--run-id` is carried in the data
/// as `meridian.run.id`, so a saved plan and every resolve see the same
/// value, and an expression reads it as `meridian.run.id`, never as data.
pub const RESERVED_DATA_KEY: &str = "meridian";

/// Whether `id` can be a run id: 1 to 32 lowercase letters, digits and
/// `-`, starting with a letter, so it fits a name or a tag on any target.
pub fn check_run_id(id: &str) -> Result<(), String> {
    let fits = !id.is_empty()
        && id.len() <= 32
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if fits {
        Ok(())
    } else {
        Err(format!(
            "the run id {id:?} must be 1 to 32 lowercase letters, digits and -, starting with a \
             letter"
        ))
    }
}

/// Puts the run id in the data, where expressions read it as
/// `meridian.run.id`.
pub fn set_run_id(data: &mut Data, id: &str) {
    let run: Data = [("id".to_owned(), Value::String(id.to_owned()))]
        .into_iter()
        .collect();
    data.insert(
        RESERVED_DATA_KEY.to_owned(),
        Value::Map([("run".to_owned(), Value::Map(run))].into_iter().collect()),
    );
}

/// The document's parameters, worked out from what the run was given and
/// their defaults, or every problem with them as one error.
fn parameters(doc: &Document, data: &Data, base: &Scope) -> Result<BTreeMap<String, Value>, Error> {
    if doc.parameters().is_empty() {
        return Ok(BTreeMap::new());
    }
    let place_default = |value: &Value, scope: &Scope, at: &str| place(value, scope, None, at);
    let mut given = crate::params::given(data.get(RESERVED_DATA_KEY));
    // A parameter nothing gives is looked up under the document's name in
    // the data (decision 0107). Only declared names are read; the rest of
    // the mapping is data like any other.
    // Meridian's own key holds the command line's values, not a document's.
    let mine = (doc.name() != crate::RESERVED_DATA_KEY)
        .then(|| data.get(doc.name()))
        .flatten();
    if let Some(Value::Map(mine)) = mine {
        given.data = mine
            .iter()
            .filter(|(k, _)| doc.parameters().contains_key(*k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
    }
    given.document = doc.name().to_owned();
    crate::params::values_given(doc.parameters(), given, base, &place_default).map_err(|problems| {
        let (path, msg) = if problems.len() == 1 {
            problems.into_iter().next().unwrap()
        } else {
            let lines: Vec<String> = problems
                .iter()
                .map(|(at, why)| format!("  {at}: {why}"))
                .collect();
            (
                "spec.parameters".to_owned(),
                format!("{} problems:\n{}", lines.len(), lines.join("\n")),
            )
        };
        Error::new(doc.position().clone(), path, msg)
    })
}

/// The scope before any variable or condition is known.
pub(crate) fn scope(data: &Data) -> Scope {
    let mut data = data.clone();
    let mut meridian = data
        .remove(RESERVED_DATA_KEY)
        .unwrap_or_else(|| Value::Map(BTreeMap::new()));
    // What was given for parameters is read as `param.<name>`, once checked
    // against the declarations, never as `meridian.*`.
    if let Value::Map(m) = &mut meridian {
        m.remove(crate::params::FROM_TEXT);
        m.remove(crate::params::FROM_ENV);
        m.remove(crate::params::FROM_FILE);
    }
    // An instance's endpoint is read as `endpoint.*` (decision 0108).
    let endpoint = match &mut meridian {
        Value::Map(m) => m.remove(crate::inventory::ENDPOINT_KEY),
        _ => None,
    };
    let scope = match endpoint {
        Some(e) => Scope::new().with("endpoint", e).with_unset_hint(
            "endpoint",
            "the endpoint has no such field or var: test for it with defined({path}) or give \
             a default with ??",
        ),
        None => Scope::new().with_unset_hint(
            "endpoint",
            "endpoint.* is read by a document that runs on endpoints, one instance each: \
             give it spec.endpoints and the run a kind: Inventory",
        ),
    };
    scope
        .with("data", Value::Map(data))
        .with_unset_hint(
            "data",
            "give it with --data or --set, or test for it with defined({path})",
        )
        .with(RESERVED_DATA_KEY, meridian)
        .with_unset_hint(
            RESERVED_DATA_KEY,
            "the run id is given with --run-id or MERIDIAN_RUN_ID, and meridian test gives \
             each case one; meridian.lab is set only in a lab cell; test for it with \
             defined({path})",
        )
}

/// [`scope`], with the document's secrets to read as `secret.<name>`.
fn scope_with(data: &Data, secrets: &Secrets) -> Scope {
    scope(data)
        .with("secret", Value::Map(secrets.values.clone()))
        .with_secrets(Arc::clone(&secrets.table))
        .with_unset_hint(
            "secret",
            "an optional secret that was not found is null: test for it with defined({path}) \
             or give a default with ??",
        )
}

/// Reads a condition. It is written bare; wrapped in an interpolation it
/// means the same.
///
/// Only a condition that starts with the opening is read as wrapped. One
/// that holds the opening further in holds it inside a quoted text, as in
/// `data.motd == '${{'`, where it is three characters like any others.
pub(crate) fn condition(text: &str) -> Result<Expr, String> {
    let wrapped = |text: &str| match Template::parse(text.trim())?.sole_source() {
        Some(source) => Ok(Expr::parse_condition(source)?),
        None => Err(
            "a condition is one expression, written bare; an interpolation cannot be mixed \
             with other text here"
                .to_owned(),
        ),
    };
    if text.trim_start().starts_with("${{") {
        return wrapped(text);
    }
    // One that does not read as an expression and holds an interpolation
    // was most likely meant as one: say that, not what the parser tripped on.
    Expr::parse_condition(text).or_else(|bare| {
        let bare = String::from(bare);
        if has_interpolation(text) {
            wrapped(text).and(Err(bare))
        } else {
            Err(bare)
        }
    })
}

/// Whether `text` is a usable name after `var.` or `cond.`.
fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `text` holds a reference only the tool can resolve.
fn has_reference(text: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        let after = &rest[at + 2..];
        if !rest[..at].ends_with('$') && !after.starts_with('{') {
            return true;
        }
        rest = after;
    }
    false
}

/// The fields a variable written in full takes besides its checks.
const VARIABLE_FIELDS: &[&str] = &["value", "description", "final"];

/// The checks a variable written in full takes, the same as a parameter's.
const VARIABLE_CHECKS: &[&str] = &[
    "type",
    "enum",
    "pattern",
    "min",
    "max",
    "minLength",
    "maxLength",
    "items",
    "properties",
    "required",
    "additionalProperties",
];

/// The value of a variable, from either of its two forms: the value alone,
/// or a mapping with `value`, a `description`, `final` and the checks a
/// parameter takes.
fn variable_body(value: &Value) -> Result<&Value, String> {
    variable(value).map(|(body, _)| body)
}

/// [`variable_body`], with the checks its value must pass when it has any.
fn variable(value: &Value) -> Result<(&Value, Option<crate::params::Param>), String> {
    let Value::Map(fields) = value else {
        return Ok((value, None));
    };
    let Some(body) = fields.get("value") else {
        return Ok((value, None));
    };
    let mut checks = BTreeMap::new();
    for (key, field) in fields {
        if VARIABLE_CHECKS.contains(&key.as_str()) {
            checks.insert(key.clone(), field.clone());
        } else if !VARIABLE_FIELDS.contains(&key.as_str()) {
            return Err(format!(
                "unknown field {key:?} (a variable written in full takes {} and the checks a \
                 parameter takes: {}; a mapping that is itself the value must not have a key \
                 named \"value\")",
                VARIABLE_FIELDS.join(", "),
                VARIABLE_CHECKS.join(", ")
            ));
        }
    }
    if let Some(flag) = fields.get("final") {
        if !matches!(flag, Value::Bool(_)) {
            return Err(format!(
                "final must be true or false, not {}",
                flag.describe()
            ));
        }
    }
    if checks.is_empty() {
        return Ok((body, None));
    }
    if !checks.contains_key("type") {
        if checks.keys().any(|k| k != "enum") {
            return Err(format!(
                "a variable's checks need its type ({})",
                crate::params::TYPES.join(", ")
            ));
        }
        checks.insert("type".to_owned(), Value::String("any".to_owned()));
    }
    let param = crate::params::read(&Value::Map(checks), "", true).map_err(|problems| {
        problems
            .into_iter()
            .map(|(at, why)| format!("{}: {why}", at.trim_start_matches('.')))
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    Ok((body, Some(param)))
}

/// Checks a `Definitions` document on its own: each declaration reads only
/// what is shared, since it is read the same into every document
/// (decision 0100).
pub(crate) fn check_definitions(def: &crate::types::Definitions, errs: &mut ErrorList) {
    let alone = Document::ResourceSet(crate::types::ResourceSet {
        api_version: crate::types::API_VERSION_V1.to_owned(),
        metadata: crate::types::Metadata {
            name: def.name.clone(),
            labels: BTreeMap::new(),
        },
        spec: crate::types::ResourceSetSpec {
            parameters: def.parameters.clone(),
            functions: def.functions.clone(),
            variables: def.variables.clone(),
            conditions: def.conditions.clone(),
            secrets: def.secrets.clone(),
            credentials: def.credentials.clone(),
            requires: def.requires.clone(),
            ..Default::default()
        },
        pos: def.pos.clone(),
    });
    check(&alone, errs);
}

/// Checks a `Composite` document on its own: its parameters, functions and
/// resources as a document's, and that it reads only its parameters, its
/// own functions, `meridian` and `each`, so it means the same wherever it
/// is used (plan 8.3).
pub(crate) fn check_composite(c: &crate::types::Composite, errs: &mut ErrorList) {
    if c.resources.is_empty() {
        errs.push(Error::new(
            c.pos.clone(),
            "spec.resources",
            "a composite needs at least one resource",
        ));
    }
    let alone = Document::ResourceSet(crate::types::ResourceSet {
        api_version: crate::types::API_VERSION_V1.to_owned(),
        metadata: crate::types::Metadata {
            name: c.name.clone(),
            labels: BTreeMap::new(),
        },
        spec: crate::types::ResourceSetSpec {
            parameters: c.parameters.clone(),
            functions: c.functions.clone(),
            resources: c.resources.clone(),
            ..Default::default()
        },
        pos: c.pos.clone(),
    });
    check(&alone, errs);
    crate::validate::check_resources(&alone, errs);
    let outside = |root: &str| -> Option<&'static str> {
        match root {
            "data" => Some(
                "a composite reads only its parameters, its own functions and meridian, so it \
                 means the same wherever it is used: give the value to it in with",
            ),
            "secret" => Some(
                "a composite reads only its parameters: give the secret to it in with, as a \
                 sensitive parameter",
            ),
            _ => None,
        }
    };
    for (i, r) in c.resources.iter().enumerate() {
        let path = format!("spec.resources[{i}]");
        let mut texts: Vec<(String, &str, bool)> = vec![
            (format!("{path}.id"), &r.id, false),
            (format!("{path}.state"), &r.state, false),
            (format!("{path}.adopt"), &r.adopt, false),
            (format!("{path}.when"), &r.when, true),
            (format!("{path}.forEach"), &r.for_each, true),
            (format!("{path}.include"), &r.include, true),
        ];
        let mut values: Vec<(String, &Value)> = Vec::new();
        for (name, value) in &r.params {
            values.push((format!("{path}.params.{name}"), value));
        }
        if let Some(with) = &r.with {
            values.push((format!("{path}.with"), with));
        }
        let mut found: Vec<(String, String)> = Vec::new();
        for (at, value) in &values {
            each_text(value, at, &mut |text, at, is_key| {
                if !is_key {
                    found.push((at.to_owned(), text.to_owned()));
                }
            });
        }
        for (at, text) in &found {
            texts.push((at.clone(), text, false));
        }
        for (j, dep) in r.depends_on.iter().enumerate() {
            texts.push((format!("{path}.dependsOn[{j}].when"), &dep.when, true));
            if !dep.document.is_empty() {
                errs.push(Error::new(
                    dep.pos.clone(),
                    format!("{path}.dependsOn[{j}].document"),
                    "a composite's resources depend on each other; give the instance the \
                     dependsOn on another document",
                ));
            }
        }
        for (j, n) in r.notifies.iter().enumerate() {
            texts.push((format!("{path}.notifies[{j}].when"), &n.when, true));
            if !n.document.is_empty() {
                errs.push(Error::new(
                    n.pos.clone(),
                    format!("{path}.notifies[{j}].document"),
                    "a composite's resources notify each other; give the instance the \
                     notifies on another document",
                ));
            }
        }
        for (at, text, bare) in texts {
            if text.is_empty() {
                continue;
            }
            let roots: BTreeSet<String> = if bare {
                match condition(text) {
                    Ok(expr) => expr.roots().into_iter().collect(),
                    Err(_) => continue,
                }
            } else if has_interpolation(text) {
                match Template::parse(text) {
                    Ok(t) => t.reads().into_iter().map(|(root, _)| root).collect(),
                    Err(_) => continue,
                }
            } else {
                continue;
            };
            if let Some(why) = roots.iter().find_map(|root| outside(root)) {
                errs.push(Error::new(r.pos.clone(), at, why));
            }
        }
    }
}

/// Per resource, the scope its fields are placed in, when it is not the
/// document's: an item of a `forEach`, or a resource of a composite.
type Scopes = BTreeMap<String, Scope>;

/// The scope a composite's resources are placed in: its parameters, its own
/// functions and `meridian`, and no data, variable, condition or secret of
/// the document using it. A secret given in `with` still reaches it as a
/// parameter, held in the run's table.
fn sealed(
    c: &crate::types::Composite,
    data: &Data,
    secrets: &Secrets,
    given: BTreeMap<String, Value>,
    at: &str,
) -> Result<Scope, (String, String)> {
    let dir = std::path::Path::new(&c.pos.file)
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let base = scope_with(data, secrets)
        .with("data", Value::Map(BTreeMap::new()))
        .with("secret", Value::Map(BTreeMap::new()))
        .with("var", Value::Map(BTreeMap::new()))
        .with("cond", Value::Map(BTreeMap::new()))
        .with_files(dir);
    let place_default = |value: &Value, scope: &Scope, at: &str| place(value, scope, None, at);
    let params = crate::params::values_given(
        &c.parameters,
        crate::params::Given {
            with: given,
            only_with: true,
            ..Default::default()
        },
        &base,
        &place_default,
    )
    .map_err(|problems| {
        let lines: Vec<String> = problems
            .iter()
            .map(|(p, why)| format!("{p}: {why}"))
            .collect();
        (
            at.to_owned(),
            format!("composite {:?} ({}): {}", c.name, c.pos, lines.join("; ")),
        )
    })?;
    let functions = crate::functions::all(&c.functions).map_err(|problems| {
        let (p, why) = problems.into_iter().next().unwrap_or_default();
        (at.to_owned(), format!("composite {:?}: {p}: {why}", c.name))
    })?;
    Ok(crate::functions::into_scope(
        base.with("param", Value::Map(params)),
        &functions,
    ))
}

/// Writes `${id.path}` references to the resources `inner` names with
/// `prefix` in front of the id.
fn prefix_references(value: &mut Value, inner: &BTreeSet<String>, prefix: &str) {
    match value {
        Value::String(text) => {
            if !has_reference(text) {
                return;
            }
            let mut out = String::with_capacity(text.len());
            let mut rest = text.as_str();
            while let Some(at) = rest.find("${") {
                let (before, after) = rest.split_at(at);
                out.push_str(before);
                let body = &after[2..];
                let escaped = before.ends_with('$') || body.starts_with('{');
                let end = body.find(['.', '}']).unwrap_or(body.len());
                let id = &body[..end];
                out.push_str("${");
                if !escaped && inner.contains(id) {
                    out.push_str(prefix);
                }
                rest = body;
            }
            out.push_str(rest);
            *text = out;
        }
        Value::List(items) => items
            .iter_mut()
            .for_each(|v| prefix_references(v, inner, prefix)),
        Value::Map(map) => map
            .values_mut()
            .for_each(|v| prefix_references(v, inner, prefix)),
        _ => {}
    }
}

/// Expands every instance of a composite among `resources` into the
/// composite's resources, each named `<instance>_<id>` and placed in the
/// composite's sealed scope. The instance's `dependsOn` and `notifies` go
/// on every one of them, and an edge to the instance becomes an edge to
/// each (plan 8.3). Gives the resources and the scope each is placed in.
#[allow(clippy::too_many_arguments)]
fn instantiate(
    resources: Vec<crate::types::Resource>,
    bound: &BTreeMap<String, Value>,
    outer: &Scope,
    composites: &BTreeMap<String, crate::types::Composite>,
    data: &Data,
    secrets: &Secrets,
    removed: &mut Vec<Removed>,
    depth: usize,
) -> Result<(Vec<crate::types::Resource>, Scopes), Error> {
    let mut out = Vec::with_capacity(resources.len());
    let mut scopes = Scopes::new();
    let mut members: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in resources {
        let here = bound
            .get(&r.id)
            .map(|each| outer.clone().with("each", each.clone()));
        let here = here.as_ref().unwrap_or(outer);
        if r.composite.is_empty() {
            if bound.contains_key(&r.id) || depth > 0 {
                scopes.insert(r.id.clone(), here.clone());
            }
            out.push(r);
            continue;
        }
        let path = format!("spec.resources[{}]", r.index);
        let fail = |at: String, why: String| {
            Error::new(r.pos.clone(), at, format!("resource {:?}: {why}", r.id))
        };
        if depth >= crate::composites::MAX_DEPTH {
            return Err(fail(
                format!("{path}.composite"),
                format!(
                    "composites are used inside one another more than {} deep",
                    crate::composites::MAX_DEPTH
                ),
            ));
        }
        let Some(c) = composites.get(&r.composite) else {
            return Err(fail(
                format!("{path}.composite"),
                format!("unknown composite {:?}", r.composite),
            ));
        };
        if !r.when.is_empty() {
            let keep = decide(&r.when, here).map_err(|why| fail(format!("{path}.when"), why))?;
            if !keep {
                removed.push(Removed {
                    subject: format!("resource {:?}", r.id),
                    condition: r.when.clone(),
                });
                continue;
            }
        }
        let at = format!("{path}.with");
        let with = r.with.clone().unwrap_or(Value::Null);
        let given = match place(&with, here, None, &at).map_err(|(at, why)| fail(at, why))? {
            Value::Null => BTreeMap::new(),
            Value::Map(given) => given,
            other => {
                return Err(fail(
                    at,
                    format!(
                        "with gives {}, and a composite's parameters are a mapping",
                        other.describe()
                    ),
                ))
            }
        };
        for name in given.keys() {
            if !c.parameters.contains_key(name) {
                let names: Vec<&str> = c.parameters.keys().map(String::as_str).collect();
                return Err(fail(
                    format!("{path}.with.{name}"),
                    format!(
                        "composite {:?} has no parameter {name:?} ({})",
                        c.name,
                        if names.is_empty() {
                            "it takes none".to_owned()
                        } else {
                            format!("it takes: {}", names.join(", "))
                        }
                    ),
                ));
            }
        }
        let inner_scope = sealed(c, data, secrets, given, &format!("{path}.with"))
            .map_err(|(at, why)| fail(at, why))?;
        let mut inner_removed = Vec::new();
        let (inner, inner_bound) =
            expand(&c.resources, &inner_scope, &mut inner_removed).map_err(|e| {
                fail(
                    format!("{path}.composite"),
                    format!("composite {:?}: {}: {}", c.name, e.path, e.msg),
                )
            })?;
        let (inner, inner_scopes) = instantiate(
            inner,
            &inner_bound,
            &inner_scope,
            composites,
            data,
            secrets,
            &mut inner_removed,
            depth + 1,
        )
        .map_err(|e| {
            fail(
                format!("{path}.composite"),
                format!("composite {:?}: {}: {}", c.name, e.path, e.msg),
            )
        })?;
        let prefix = format!("{}_", r.id);
        let ids: BTreeSet<String> = inner.iter().map(|i| i.id.clone()).collect();
        for gone in inner_removed {
            let subject = gone
                .subject
                .strip_prefix("resource \"")
                .map_or(gone.subject.clone(), |rest| {
                    format!("resource \"{prefix}{rest}")
                });
            removed.push(Removed {
                subject,
                condition: gone.condition,
            });
        }
        let mut kept = Vec::new();
        for mut ir in inner {
            let scope = inner_scopes
                .get(&ir.id)
                .cloned()
                .unwrap_or_else(|| inner_scope.clone());
            let new_id = format!("{prefix}{}", ir.id);
            if !placed_id_ok(&new_id) {
                return Err(fail(
                    format!("{path}.id"),
                    format!(
                        "the composite's resource {:?} would be named {new_id:?}; an id is \
                         letters, digits, _, - and ., at most 128 long",
                        ir.id
                    ),
                ));
            }
            if !ir.when.is_empty() {
                let keep = decide(&ir.when, &scope).map_err(|why| {
                    fail(
                        format!("{path}.composite"),
                        format!("composite {:?}: resource {:?}: when: {why}", c.name, ir.id),
                    )
                })?;
                if !keep {
                    removed.push(Removed {
                        subject: format!("resource {new_id:?}"),
                        condition: ir.when.clone(),
                    });
                    continue;
                }
                ir.when = String::new();
            }
            for dep in &mut ir.depends_on {
                if ids.contains(&dep.resource) {
                    dep.resource = format!("{prefix}{}", dep.resource);
                }
            }
            for n in &mut ir.notifies {
                if ids.contains(&n.resource) {
                    n.resource = format!("{prefix}{}", n.resource);
                }
            }
            if !ir.included {
                for value in ir.params.values_mut() {
                    prefix_references(value, &ids, &prefix);
                }
            }
            ir.depends_on.extend(r.depends_on.iter().cloned());
            ir.notifies.extend(r.notifies.iter().cloned());
            ir.index = r.index;
            ir.id = new_id;
            scopes.insert(ir.id.clone(), scope);
            kept.push(ir);
        }
        members.insert(r.id.clone(), kept.iter().map(|k| k.id.clone()).collect());
        out.extend(kept);
        if out.len() > crate::composites::MAX_RESOURCES {
            return Err(fail(
                format!("{path}.composite"),
                format!(
                    "the document expands to more than {} resources, through forEach and \
                     composites",
                    crate::composites::MAX_RESOURCES
                ),
            ));
        }
    }
    // An edge to an instance is an edge to each of its resources.
    if !members.is_empty() {
        for r in &mut out {
            if let Some(n) = r
                .notifies
                .iter()
                .find(|n| n.document.is_empty() && members.contains_key(&n.resource))
            {
                return Err(Error::new(
                    n.pos.clone(),
                    format!("spec.resources[{}].notifies", r.index),
                    format!(
                        "resource {:?} notifies {:?}, an instance of a composite: notify one of \
                         its resources, such as {:?}",
                        r.id,
                        n.resource,
                        members[&n.resource].first().cloned().unwrap_or_default()
                    ),
                ));
            }
            let mut deps = Vec::with_capacity(r.depends_on.len());
            for dep in r.depends_on.drain(..) {
                match members.get(&dep.resource) {
                    Some(all) if dep.document.is_empty() => {
                        deps.extend(all.iter().map(|id| crate::types::Dependency {
                            resource: id.clone(),
                            ..dep.clone()
                        }));
                    }
                    _ => deps.push(dep),
                }
            }
            r.depends_on = deps;
        }
    }
    Ok((out, scopes))
}

/// Checks that every `var.<name>` and `cond.<name>` an expression reads is
/// declared.
fn declared(reads: &BTreeSet<(String, Option<String>)>, doc: &Document) -> Result<(), String> {
    for (root, key) in reads {
        let (known, field, noun): (Vec<&String>, _, _) = match root.as_str() {
            "param" => (doc.parameters().keys().collect(), "parameters", "parameter"),
            "var" => (doc.variables().keys().collect(), "variables", "variable"),
            "cond" => (doc.conditions().keys().collect(), "conditions", "condition"),
            "secret" => (
                doc.secrets().iter().map(|s| &s.name).collect(),
                "secrets",
                "secret",
            ),
            _ => continue,
        };
        let Some(key) = key else {
            return Err(format!(
                "{root} must be followed by the name of a {noun}, as in {root}.name"
            ));
        };
        if !known.contains(&key) {
            let have = if known.is_empty() {
                format!("spec.{field} declares none")
            } else {
                let names: Vec<&str> = known.iter().map(|k| k.as_str()).collect();
                format!("spec.{field} declares: {}", names.join(", "))
            };
            return Err(format!("{root}.{key} is not declared ({have})"));
        }
    }
    Ok(())
}

/// What is wrong with one entry of `spec.secrets`, with where.
fn secret_problems(secret: &Secret, path: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut fail = |field: &str, why: String| found.push((format!("{path}.{field}"), why));

    if secret.name.is_empty() {
        fail(
            "name",
            "a secret needs a name; it is read as secret.<name>".to_owned(),
        );
    } else if !is_name(&secret.name) {
        fail(
            "name",
            format!(
                "{:?} is not a usable name: a secret is read as secret.<name>, so its name is \
                 letters, digits and underscores, and does not start with a digit",
                secret.name
            ),
        );
    }

    if has_interpolation(&secret.name) {
        fail("name", NOT_INTERPOLATED.to_owned());
    }
    // Each place it is looked for: what is written out, what the provider
    // needs, and the fields that mean nothing to it.
    for (at, source) in secret.sources().iter().enumerate() {
        let under = match at {
            0 => String::new(),
            n => format!("fallback[{}].", n - 1),
        };
        let written = [
            ("from", source.from.as_str()),
            ("key", source.key.as_str()),
            ("path", source.path.as_str()),
            ("service", source.service.as_str()),
            ("account", source.account.as_str()),
        ]
        .into_iter()
        .chain(source.command.iter().map(|arg| ("command", arg.as_str())))
        .chain(
            source
                .attributes
                .iter()
                .flat_map(|(name, value)| [("attributes", name.as_str()), ("attributes", value)]),
        );
        let mut seen = Vec::new();
        for (field, text) in written {
            if has_interpolation(text) && !seen.contains(&field) {
                seen.push(field);
                fail(&format!("{under}{field}"), NOT_INTERPOLATED.to_owned());
            }
        }
        for (field, why) in source.problems() {
            fail(&format!("{under}{field}"), why);
        }
    }
    found
}

/// Why a secret's declaration takes no interpolation.
const NOT_INTERPOLATED: &str = "where a secret comes from is written out, so that it can be \
                                read without any data; it cannot be interpolated";

/// Visits every piece of text inside a value, with the path to it. A mapping
/// key is visited too, with `is_key` set.
fn each_text<'v>(value: &'v Value, path: &str, visit: &mut dyn FnMut(&'v str, &str, bool)) {
    match value {
        Value::String(text) => visit(text, path, false),
        Value::List(items) => {
            for (i, item) in items.iter().enumerate() {
                each_text(item, &format!("{path}[{i}]"), visit);
            }
        }
        Value::Map(entries) => {
            for (key, item) in entries {
                let at = format!("{path}.{key}");
                visit(key, &at, true);
                each_text(item, &at, visit);
            }
        }
        _ => {}
    }
}

const SKELETON: &str = "cannot be interpolated: it is part of the document's skeleton, which \
                        must be checkable without any data";

/// One variable or named condition.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Decl {
    root: &'static str,
    name: String,
}

impl Decl {
    fn show(&self) -> String {
        format!("{}.{}", self.root, self.name)
    }
}

/// The variables and conditions a declaration reads.
fn reads_of(decl: &Decl, doc: &Document) -> BTreeSet<Decl> {
    let mut reads = BTreeSet::new();
    match decl.root {
        "var" => {
            if let Some(Ok(body)) = doc.variables().get(&decl.name).map(variable_body) {
                each_text(body, "", &mut |text, _, _| {
                    if has_interpolation(text) {
                        if let Ok(template) = Template::parse(text) {
                            reads.extend(template.reads());
                        }
                    }
                });
            }
        }
        _ => {
            if let Some(Ok(expr)) = doc.conditions().get(&decl.name).map(|c| condition(c)) {
                reads = expr.reads();
            }
        }
    }
    declarations_among(reads, doc)
}

/// The variables and named conditions among what an expression reads.
fn declarations_among(reads: BTreeSet<(String, Option<String>)>, doc: &Document) -> BTreeSet<Decl> {
    reads
        .into_iter()
        .filter_map(|(root, key)| {
            let root = match root.as_str() {
                "var" if doc.variables().contains_key(key.as_ref()?) => "var",
                "cond" if doc.conditions().contains_key(key.as_ref()?) => "cond",
                _ => return None,
            };
            Some(Decl { root, name: key? })
        })
        .collect()
}

/// Every variable and named condition `spec.when` needs, directly or through
/// another.
fn needed_by_when(doc: &Document) -> BTreeSet<Decl> {
    let mut needed = BTreeSet::new();
    let mut waiting: Vec<Decl> = condition(doc.when())
        .map(|expr| declarations_among(expr.reads(), doc))
        .unwrap_or_default()
        .into_iter()
        .collect();
    while let Some(decl) = waiting.pop() {
        if needed.insert(decl.clone()) {
            waiting.extend(reads_of(&decl, doc));
        }
    }
    needed
}

/// The order to work the declarations out in, each after what it reads; or
/// the circle that makes that impossible, closing on the name it opened with.
fn order(doc: &Document) -> Result<Vec<Decl>, Vec<Decl>> {
    let all: Vec<Decl> = doc
        .variables()
        .keys()
        .map(|name| Decl {
            root: "var",
            name: name.clone(),
        })
        .chain(doc.conditions().keys().map(|name| Decl {
            root: "cond",
            name: name.clone(),
        }))
        .collect();
    let reads: BTreeMap<&Decl, Vec<Decl>> = all
        .iter()
        .map(|d| (d, reads_of(d, doc).into_iter().collect()))
        .collect();

    let mut done: BTreeSet<&Decl> = BTreeSet::new();
    let mut out = Vec::with_capacity(all.len());
    for start in &all {
        if done.contains(start) {
            continue;
        }
        // The path being walked, each with how many of its reads were followed.
        let mut path: Vec<(&Decl, usize)> = vec![(start, 0)];
        while let Some(&mut (decl, ref mut followed)) = path.last_mut() {
            let Some(next) = reads[decl].get(*followed) else {
                done.insert(decl);
                out.push(decl.clone());
                path.pop();
                continue;
            };
            *followed += 1;
            let Some((next, _)) = reads.get_key_value(next) else {
                continue;
            };
            if done.contains(next) {
                continue;
            }
            if let Some(opens) = path.iter().position(|(d, _)| d == next) {
                let mut circle: Vec<Decl> =
                    path[opens..].iter().map(|(d, _)| (*d).clone()).collect();
                circle.push((*next).clone());
                return Err(circle);
            }
            path.push((next, 0));
        }
    }
    Ok(out)
}

/// Checks everything about a document's expressions that needs no data.
pub(crate) fn check(doc: &Document, errs: &mut ErrorList) {
    let pos = doc.position();
    let mut names = crate::functions::into_names(names(), doc.functions());
    // `endpoint.*` is read only by a document that runs on endpoints
    // (decision 0108).
    let on_endpoints = match doc {
        Document::ResourceSet(d) => d.spec.endpoints.is_some() || d.spec.instance.is_some(),
        Document::Infrastructure(_) => false,
    };
    if !on_endpoints {
        names = names.without("endpoint").refuse(
            "endpoint",
            "endpoint.* is read by a document that runs on endpoints, one instance each: give \
             it spec.endpoints and the run a kind: Inventory",
        );
    }
    let mut fail =
        |pos: &Position, path: String, msg: String| errs.push(Error::new(pos.clone(), path, msg));

    let check_condition = |text: &str| -> Result<(), String> {
        let expr = condition(text)?;
        expr.check(&names)?;
        declared(&expr.reads(), doc)
    };
    let check_text = |text: &str| -> Result<(), String> {
        if !has_interpolation(text) {
            return Ok(());
        }
        let template = Template::parse(text)?;
        template.check(&names)?;
        declared(&template.reads(), doc)
    };
    // Text in a field that is shown, stored or shapes the document.
    let check_shown = |text: &str| -> Result<(), String> {
        check_text(text)?;
        if has_interpolation(text)
            && Template::parse(text)?
                .reads()
                .iter()
                .any(|(root, _)| root == "secret")
        {
            return Err(NOT_FOR_SECRETS.to_owned());
        }
        Ok(())
    };

    for (at, why) in crate::params::problems(doc.parameters()) {
        fail(pos, at, why);
    }
    if let Err(problems) = crate::requires::read(doc.requires(), "spec.requires") {
        for (at, why) in problems {
            fail(pos, at, why);
        }
    }
    if let Err(problems) = crate::functions::all(doc.functions()) {
        for (at, why) in problems {
            fail(pos, at, why);
        }
    }
    // A default or a rule reads parameters, data and meridian.run.id.
    let param_names = crate::params::names();
    for (name, value) in doc.parameters() {
        let Value::Map(fields) = value else { continue };
        let path = format!("spec.parameters.{name}");
        if let Some(default) = fields.get("default") {
            let mut problems = Vec::new();
            each_text(
                default,
                &format!("{path}.default"),
                &mut |text, at, is_key| {
                    if is_key || !has_interpolation(text) {
                        return;
                    }
                    let checked = Template::parse(text)
                        .map_err(|e| e.to_string())
                        .and_then(|t| {
                            t.check(&param_names).map_err(|e| e.to_string())?;
                            declared(&t.reads(), doc)
                        });
                    if let Err(why) = checked {
                        problems.push((at.to_owned(), why));
                    }
                },
            );
            for (at, why) in problems {
                fail(pos, at, why);
            }
        }
        if let Some(Value::List(rules)) = fields.get("validate") {
            for (i, rule) in rules.iter().enumerate() {
                let Value::Map(rule) = rule else { continue };
                let Some(Value::String(text)) = rule.get("rule") else {
                    continue;
                };
                let checked = condition(text).and_then(|e| {
                    e.check(&param_names).map_err(|e| e.to_string())?;
                    declared(&e.reads(), doc)
                });
                if let Err(why) = checked {
                    fail(pos, format!("{path}.validate[{i}].rule"), why);
                }
            }
        }
    }

    let mut seen = BTreeSet::new();
    for (i, secret) in doc.secrets().iter().enumerate() {
        let path = format!("spec.secrets[{i}]");
        for (at, why) in secret_problems(secret, &path) {
            fail(&secret.pos, at, why);
        }
        if !secret.name.is_empty() && !seen.insert(&secret.name) {
            fail(
                &secret.pos,
                format!("{path}.name"),
                format!("the secret {:?} is declared twice", secret.name),
            );
        }
    }

    for (name, value) in doc.variables() {
        let path = format!("spec.variables.{name}");
        if !is_name(name) {
            fail(
                pos,
                path.clone(),
                format!(
                    "{name:?} is not a usable name: a variable is read as var.<name>, so its \
                     name is letters, digits and underscores, and does not start with a digit"
                ),
            );
        }
        let body = match variable_body(value) {
            Ok(body) => body,
            Err(why) => {
                fail(pos, path, why);
                continue;
            }
        };
        let mut problems = Vec::new();
        each_text(body, &path, &mut |text, at, is_key| {
            if is_key {
                if has_interpolation(text) {
                    problems.push((at.to_owned(), format!("a mapping key {SKELETON}")));
                }
            } else if has_reference(text) {
                problems.push((
                    at.to_owned(),
                    "a variable is worked out before the tool runs, so it cannot hold a \
                     ${id.path} reference; write the reference where it is used"
                        .to_owned(),
                ));
            } else if let Err(why) = check_text(text) {
                problems.push((at.to_owned(), why));
            }
        });
        for (at, why) in problems {
            fail(pos, at, why);
        }
    }

    for (name, text) in doc.conditions() {
        let path = format!("spec.conditions.{name}");
        if !is_name(name) {
            fail(
                pos,
                path.clone(),
                format!(
                    "{name:?} is not a usable name: a condition is read as cond.<name>, so \
                     its name is letters, digits and underscores, and does not start with a \
                     digit"
                ),
            );
        }
        if text.is_empty() {
            fail(pos, path, "a named condition needs an expression".into());
        } else if let Err(why) = check_condition(text) {
            fail(pos, path, why);
        }
    }

    if let Err(circle) = order(doc) {
        let first = &circle[0];
        let names: Vec<String> = circle.iter().map(Decl::show).collect();
        let field = if first.root == "var" {
            "variables"
        } else {
            "conditions"
        };
        fail(
            pos,
            format!("spec.{field}.{}", first.name),
            format!(
                "these read each other in a circle, so none can be worked out: {}",
                names.join(" -> ")
            ),
        );
    }

    if !doc.when().is_empty() {
        if let Err(why) = check_condition(doc.when()) {
            fail(pos, "spec.when".into(), why);
        }
    }
    for (path, text) in [
        ("spec.target", doc.target()),
        ("spec.targetVersion", doc.target_version()),
    ] {
        if let Err(why) = check_shown(text) {
            fail(pos, path.into(), why);
        }
    }
    if has_interpolation(doc.name()) {
        fail(pos, "metadata.name".into(), SKELETON.into());
    }
    for (key, value) in doc.labels() {
        if has_interpolation(key) {
            fail(
                pos,
                format!("metadata.labels.{key}"),
                format!("a label name {SKELETON}"),
            );
        }
        if let Err(why) = check_shown(value) {
            fail(pos, format!("metadata.labels.{key}"), why);
        }
    }
    if let Some(th) = doc
        .as_resource_set()
        .and_then(|d| d.spec.target_host.as_ref())
    {
        if let Err(why) = check_shown(&th.host) {
            fail(&th.pos, "spec.targetHost.host".into(), why);
        }
        for (field, text) in [
            ("ref", &th.r#ref),
            ("output", &th.output),
            ("from", &th.from),
        ] {
            if has_interpolation(text) {
                fail(&th.pos, format!("spec.targetHost.{field}"), SKELETON.into());
            }
        }
    }

    // A credential's plain fields reach the tool in the open, on its command
    // line or in its inventory, so what they read is checked as shown text.
    // Its secret fields are checked by validate against the type.
    for (i, credential) in doc.credentials().iter().enumerate() {
        let Some(kind) = credential.kind() else {
            continue;
        };
        for (field, value) in &credential.fields {
            if kind.is_secret(field) || kind.is_flag(field) {
                continue;
            }
            if let Value::String(text) = value {
                if let Err(why) = check_shown(text) {
                    fail(
                        &credential.pos,
                        format!("spec.credentials[{i}].{field}"),
                        why,
                    );
                }
            }
        }
    }

    // Settings reach the tool as a param does, so they are checked the same
    // way; a mapping key in them is a name the target reads, not a value.
    let mut problems = Vec::new();
    for (name, value) in doc.settings() {
        let at = format!("spec.settings.{name}");
        if has_interpolation(name) {
            problems.push((at.clone(), format!("a setting's name {SKELETON}")));
        }
        each_text(value, &at, &mut |text, at, is_key| {
            if is_key {
                if has_interpolation(text) {
                    problems.push((at.to_owned(), format!("a mapping key {SKELETON}")));
                }
            } else if let Err(why) = check_text(text) {
                problems.push((at.to_owned(), why));
            }
        });
    }
    for (at, why) in problems {
        fail(pos, at, why);
    }

    let each_names = names.clone().allow("each");
    for (i, r) in doc.resources().iter().enumerate() {
        let path = format!("spec.resources[{i}]");
        if has_interpolation(&r.r#type) {
            fail(&r.pos, format!("{path}.type"), SKELETON.into());
        }
        // Inside a forEach, everything but the skeleton may read `each`.
        let names = if r.for_each.is_empty() {
            &names
        } else {
            &each_names
        };
        let check_condition = |text: &str| -> Result<(), String> {
            let expr = condition(text)?;
            expr.check(names)?;
            declared(&expr.reads(), doc)
        };
        let check_text = |text: &str| -> Result<(), String> {
            if !has_interpolation(text) {
                return Ok(());
            }
            let template = Template::parse(text)?;
            template.check(names)?;
            declared(&template.reads(), doc)
        };
        let check_shown = |text: &str| -> Result<(), String> {
            check_text(text)?;
            if has_interpolation(text)
                && Template::parse(text)?
                    .reads()
                    .iter()
                    .any(|(root, _)| root == "secret")
            {
                return Err(NOT_FOR_SECRETS.to_owned());
            }
            Ok(())
        };
        if !r.include.is_empty() {
            let read = condition(&r.include).and_then(|expr| {
                expr.check(&crate::functions::into_names(
                    names_outside_each(),
                    doc.functions(),
                ))?;
                declared(&expr.reads(), doc)?;
                Ok(expr.roots())
            });
            match read {
                Err(why) => fail(&r.pos, format!("{path}.include"), why),
                Ok(roots) if roots.contains("secret") => fail(
                    &r.pos,
                    format!("{path}.include"),
                    "include reads a secret; what it gives is placed as written, so a secret \
                     belongs in a written resource's params"
                        .into(),
                ),
                Ok(_) => {}
            }
            continue;
        }
        if r.for_each.is_empty() {
            if has_interpolation(&r.id) {
                fail(
                    &r.pos,
                    format!("{path}.id"),
                    format!("{SKELETON}; an id is placed only in a resource with forEach"),
                );
            }
        } else {
            let read = condition(&r.for_each).and_then(|expr| {
                expr.check(&crate::functions::into_names(
                    names_outside_each(),
                    doc.functions(),
                ))?;
                declared(&expr.reads(), doc)?;
                Ok(expr.roots())
            });
            match read {
                Err(why) => fail(&r.pos, format!("{path}.forEach"), why),
                Ok(roots) if roots.contains("secret") => fail(
                    &r.pos,
                    format!("{path}.forEach"),
                    "forEach reads a secret, and the shape of a document cannot depend on a \
                     value that is never shown"
                        .into(),
                ),
                Ok(_) => {}
            }
            let reads_each = has_interpolation(&r.id)
                && Template::parse(&r.id)
                    .map(|t| t.reads().iter().any(|(root, _)| root == "each"))
                    .unwrap_or(false);
            if !reads_each {
                fail(
                    &r.pos,
                    format!("{path}.id"),
                    "a resource with forEach is repeated once per item, so its id must read \
                     each, as in id: site_${{ each.key }}"
                        .into(),
                );
            } else if let Err(why) = check_shown(&r.id) {
                fail(&r.pos, format!("{path}.id"), why);
            }
        }
        if !r.when.is_empty() {
            if let Err(why) = check_condition(&r.when) {
                fail(&r.pos, format!("{path}.when"), why);
            }
        }
        if let Err(why) = check_shown(&r.state) {
            fail(&r.pos, format!("{path}.state"), why);
        }
        if let Err(why) = check_shown(&r.adopt) {
            fail(&r.pos, format!("{path}.adopt"), why);
        }
        let mut problems = Vec::new();
        for (name, value) in &r.params {
            let at = format!("{path}.params.{name}");
            if has_interpolation(name) {
                problems.push((at.clone(), format!("a param name {SKELETON}")));
            }
            each_text(value, &at, &mut |text, at, is_key| {
                if is_key {
                    if has_interpolation(text) {
                        problems.push((at.to_owned(), format!("a mapping key {SKELETON}")));
                    }
                } else if let Err(why) = check_text(text) {
                    problems.push((at.to_owned(), why));
                }
            });
        }
        for (at, why) in problems {
            fail(&r.pos, at, why);
        }
        let mut problems = Vec::new();
        match &r.with {
            None | Some(Value::Map(_)) => {}
            Some(Value::String(text)) if has_interpolation(text) => {}
            Some(other) => problems.push((
                format!("{path}.with"),
                format!(
                    "with is a mapping of the composite's parameters, or one expression that \
                     gives one, not {}",
                    other.describe()
                ),
            )),
        }
        if let Some(with) = &r.with {
            let at = format!("{path}.with");
            each_text(with, &at, &mut |text, at, is_key| {
                if is_key {
                    if has_interpolation(text) {
                        problems.push((at.to_owned(), format!("a mapping key {SKELETON}")));
                    }
                } else if has_reference(text) {
                    problems.push((
                        at.to_owned(),
                        "a composite's parameters are worked out before the tool runs, so \
                         with cannot hold a ${id.path} reference"
                            .to_owned(),
                    ));
                } else if let Err(why) = check_text(text) {
                    problems.push((at.to_owned(), why));
                }
            });
        }
        if !r.composite.is_empty() {
            if !r.r#type.is_empty() {
                problems.push((
                    format!("{path}.type"),
                    "an instance of a composite has no type: its resources have theirs".to_owned(),
                ));
            }
            if !r.params.is_empty() {
                problems.push((
                    format!("{path}.params"),
                    "an instance of a composite gives its values in with, not params".to_owned(),
                ));
            }
            if !r.adopt.is_empty() || !r.runtime_when.is_empty() || !r.state.is_empty() {
                problems.push((
                    path.clone(),
                    "an instance of a composite takes no state, adopt or runtimeWhen: set them \
                     on the composite's resources"
                        .to_owned(),
                ));
            }
        } else if r.with.is_some() {
            problems.push((
                format!("{path}.with"),
                "with gives a composite's parameters, and this resource is not an instance of \
                 one; give a resource's settings in params"
                    .to_owned(),
            ));
        }
        for (at, why) in problems {
            fail(&r.pos, at, why);
        }
        for (j, dep) in r.depends_on.iter().enumerate() {
            let p = format!("{path}.dependsOn[{j}]");
            for (field, text) in [("resource", &dep.resource), ("document", &dep.document)] {
                if has_interpolation(text) {
                    fail(&dep.pos, format!("{p}.{field}"), SKELETON.into());
                }
            }
            if !dep.when.is_empty() {
                if let Err(why) = check_condition(&dep.when) {
                    fail(&dep.pos, format!("{p}.when"), why);
                }
            }
        }
        for (j, n) in r.notifies.iter().enumerate() {
            let p = format!("{path}.notifies[{j}]");
            for (field, text) in [
                ("resource", &n.resource),
                ("document", &n.document),
                ("action", &n.action),
            ] {
                if has_interpolation(text) {
                    fail(&n.pos, format!("{p}.{field}"), SKELETON.into());
                }
            }
            if !n.when.is_empty() {
                if let Err(why) = check_condition(&n.when) {
                    fail(&n.pos, format!("{p}.when"), why);
                }
            }
        }
    }

    for (i, o) in doc.outputs().iter().enumerate() {
        let p = format!("spec.outputs[{i}]");
        if has_interpolation(&o.name) {
            fail(&o.pos, format!("{p}.name"), SKELETON.into());
        }
        if !o.when.is_empty() {
            if let Err(why) = check_condition(&o.when) {
                fail(&o.pos, format!("{p}.when"), why);
            }
        }
        if let Err(why) = check_shown(&o.value) {
            fail(&o.pos, format!("{p}.value"), why);
        }
    }
}

/// Places every interpolation in a value. With `literal`, what is placed can
/// never become a reference the tool resolves.
fn place(
    value: &Value,
    scope: &Scope,
    literal: Option<&[PlacedEscape]>,
    path: &str,
) -> Result<Value, (String, String)> {
    Ok(match value {
        Value::String(text) if has_interpolation(text) => {
            let template =
                Template::parse(text).map_err(|why| (path.to_owned(), why.to_string()))?;
            let decided = match literal {
                Some(escapes) => template.eval_literal_with(scope, escapes),
                None => template.eval(scope),
            };
            decided.map_err(|why| (path.to_owned(), why.to_string()))?
        }
        Value::List(items) => Value::List(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| place(item, scope, literal, &format!("{path}[{i}]")))
                .collect::<Result<_, _>>()?,
        ),
        Value::Map(entries) => Value::Map(
            entries
                .iter()
                .map(|(key, item)| {
                    let at = format!("{path}.{key}");
                    if has_interpolation(key) {
                        return Err((at, format!("a mapping key {SKELETON}")));
                    }
                    Ok((key.clone(), place(item, scope, literal, &at)?))
                })
                .collect::<Result<_, _>>()?,
        ),
        other => other.clone(),
    })
}

/// Why a secret is refused everywhere but a resource's `params`.
const NOT_FOR_SECRETS: &str = "a secret cannot be used here: this field is shown, stored or \
                               shapes the document. A secret can be read by a when, and placed \
                               in a resource's params";

/// Places the interpolations of a field that is text, such as `state`.
fn place_text(
    text: &mut String,
    scope: &Scope,
    literal: Option<&[PlacedEscape]>,
) -> Result<(), String> {
    if !has_interpolation(text) {
        return Ok(());
    }
    let template = Template::parse(text)?;
    let decided = match literal {
        Some(escapes) => template.eval_literal_with(scope, escapes),
        None => template.eval(scope),
    }?;
    *text = match decided {
        Value::String(s) => s,
        value @ (Value::Bool(_) | Value::Int(_) | Value::Uint(_) | Value::Float(_)) => {
            value.canonical()
        }
        Value::Secret(_) => return Err(NOT_FOR_SECRETS.to_owned()),
        other => {
            return Err(format!(
                "this field is text, and the interpolation gives {}",
                other.describe()
            ))
        }
    };
    Ok(())
}

/// Works out the document's variables and named conditions, each after what
/// it reads, and returns the scope every other expression is decided in.
///
/// With `only`, just those are worked out: what `spec.when` needs, so that a
/// document it leaves out is not worked out any further, and fetches nothing.
fn declarations(
    doc: &Document,
    data: &Data,
    secrets: &Secrets,
    only: Option<&BTreeSet<Decl>>,
) -> Result<Scope, Error> {
    let pos = doc.position();
    let base = scope_with(data, secrets).with_files(document_dir(doc));
    let params = parameters(doc, data, &base)?;
    let functions = crate::functions::all(doc.functions()).map_err(|problems| {
        let (at, why) = problems.into_iter().next().unwrap_or_default();
        Error::new(pos.clone(), at, why)
    })?;
    let base = crate::functions::into_scope(base.with("param", Value::Map(params)), &functions);
    if doc.variables().is_empty() && doc.conditions().is_empty() {
        return Ok(base
            .with("var", Value::Map(BTreeMap::new()))
            .with("cond", Value::Map(BTreeMap::new())));
    }
    let order = order(doc).map_err(|circle| {
        let names: Vec<String> = circle.iter().map(Decl::show).collect();
        Error::new(
            pos.clone(),
            "spec",
            format!(
                "these read each other in a circle, so none can be worked out: {}",
                names.join(" -> ")
            ),
        )
    })?;

    let mut vars: BTreeMap<String, Value> = BTreeMap::new();
    let mut conds: BTreeMap<String, Value> = BTreeMap::new();
    let scoped = |vars: &BTreeMap<String, Value>, conds: &BTreeMap<String, Value>| {
        base.clone()
            .with("var", Value::Map(vars.clone()))
            .with("cond", Value::Map(conds.clone()))
    };
    for decl in order {
        if only.is_some_and(|needed| !needed.contains(&decl)) {
            continue;
        }
        let scope = scoped(&vars, &conds);
        if decl.root == "var" {
            let path = format!("spec.variables.{}", decl.name);
            let value = &doc.variables()[&decl.name];
            let (body, checks) =
                variable(value).map_err(|why| Error::new(pos.clone(), path.clone(), why))?;
            let value = place(body, &scope, None, &path)
                .map_err(|(at, why)| Error::new(pos.clone(), at, why))?;
            if let Some(checks) = checks {
                if let Some((at, why)) = checks.check(&value, &path).into_iter().next() {
                    return Err(Error::new(pos.clone(), at, why));
                }
            }
            vars.insert(decl.name, value);
        } else {
            let path = format!("spec.conditions.{}", decl.name);
            let text = &doc.conditions()[&decl.name];
            let decided = condition(text)
                .and_then(|expr| Ok(expr.truth(&scope)?))
                .map_err(|why| Error::new(pos.clone(), path, why))?;
            conds.insert(decl.name, Value::Bool(decided));
        }
    }
    Ok(scoped(&vars, &conds))
}

/// The directory `file()` and `template()` read beneath: the one the
/// document's file is in.
fn document_dir(doc: &Document) -> std::path::PathBuf {
    match std::path::Path::new(&doc.position().file).parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    }
}

/// Whether a value holds a secret anywhere.
fn holds_secret(value: &Value) -> bool {
    match value {
        Value::Secret(_) => true,
        Value::List(items) => items.iter().any(holds_secret),
        Value::Map(map) => map.values().any(holds_secret),
        _ => false,
    }
}

/// The most items one `forEach` may repeat a resource for.
pub const MAX_FOR_EACH_ITEMS: usize = 10_000;

/// Whether a placed id is safe in every tool's file: letters, digits, `_`,
/// `-` and `.`, starting with a letter or digit, at most 128 long.
fn placed_id_ok(id: &str) -> bool {
    id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Repeats each resource that has a `forEach` once per item, with `each`
/// bound: its `id` is placed and its `when` decided per item. Gives the
/// resources and, by id, the `each` every repeated one is placed with.
fn expand(
    resources: &[crate::types::Resource],
    scope: &Scope,
    removed: &mut Vec<Removed>,
) -> Result<(Vec<crate::types::Resource>, BTreeMap<String, Value>), Error> {
    let mut out = Vec::with_capacity(resources.len());
    let mut bound: BTreeMap<String, Value> = BTreeMap::new();
    // Which item gave each id, to name both when two collide.
    let mut from: BTreeMap<String, String> = BTreeMap::new();
    for r in resources {
        if !r.include.is_empty() {
            let path = format!("spec.resources[{}].include", r.index);
            let fail = |why: String| Error::new(r.pos.clone(), path.clone(), why);
            let given = condition(&r.include)
                .and_then(|expr| Ok(expr.eval(scope)?))
                .map_err(&fail)?;
            if holds_secret(&given) {
                return Err(fail(
                    "include gives a secret; what it gives is placed as written, so a secret \
                     belongs in a written resource's params"
                        .to_owned(),
                ));
            }
            for item in crate::include::resources(given, r).map_err(&fail)? {
                if !placed_id_ok(&item.id) {
                    return Err(fail(format!(
                        "include gives the id {:?}; an id is letters, digits, _, - and ., \
                         starting with a letter or digit, at most 128 long",
                        item.id
                    )));
                }
                let taken = from.contains_key(&item.id)
                    || resources
                        .iter()
                        .any(|o| o.for_each.is_empty() && o.include.is_empty() && o.id == item.id);
                if taken {
                    return Err(fail(format!(
                        "include gives the id {:?}, which another resource has",
                        item.id
                    )));
                }
                from.insert(item.id.clone(), "include".to_owned());
                out.push(item);
            }
            continue;
        }
        if r.for_each.is_empty() {
            out.push(r.clone());
            continue;
        }
        let path = format!("spec.resources[{}]", r.index);
        let fail = |at: &str, why: String| {
            Error::new(
                r.pos.clone(),
                format!("{path}.{at}"),
                format!("resource {:?}: {why}", r.id),
            )
        };
        let over = condition(&r.for_each)
            .and_then(|expr| Ok(expr.eval(scope)?))
            .map_err(|why| fail("forEach", why))?;
        if holds_secret(&over) {
            return Err(fail(
                "forEach",
                "forEach reads a secret, and the shape of a document cannot depend on a value \
                 that is never shown"
                    .to_owned(),
            ));
        }
        let items: Vec<(String, Value, Value)> = match over {
            Value::List(items) => items
                .into_iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v, Value::Int(i as i64)))
                .collect(),
            Value::Map(map) => map
                .into_iter()
                .enumerate()
                .map(|(i, (k, v))| (k, v, Value::Int(i as i64)))
                .collect(),
            Value::Null => Vec::new(),
            other => {
                return Err(fail(
                    "forEach",
                    format!(
                        "forEach goes over a list or a mapping, not {}",
                        other.describe()
                    ),
                ))
            }
        };
        if items.len() > MAX_FOR_EACH_ITEMS {
            return Err(fail(
                "forEach",
                format!(
                    "forEach gives {} items, over the limit of {MAX_FOR_EACH_ITEMS}",
                    items.len()
                ),
            ));
        }
        for (key, value, index) in items {
            let each = Value::Map(BTreeMap::from([
                ("key".to_owned(), Value::String(key.clone())),
                ("value".to_owned(), value),
                ("index".to_owned(), index),
            ]));
            let item_scope = scope.clone().with("each", each.clone());
            let mut item = r.clone();
            item.for_each = String::new();
            place_text(&mut item.id, &item_scope, None).map_err(|why| fail("id", why))?;
            if item.id.is_empty() {
                return Err(fail("id", format!("the item {key:?} gives an empty id")));
            }
            // The id is written into the tool's own file, so what data
            // places in it is held to the spelling every target takes.
            if !placed_id_ok(&item.id) {
                return Err(fail(
                    "id",
                    format!(
                        "the item {key:?} gives the id {:?}; a placed id is letters, digits, _, - \
                         and ., starting with a letter or digit, at most 128 long",
                        item.id
                    ),
                ));
            }
            if let Some(first) = from.get(&item.id) {
                return Err(fail(
                    "id",
                    format!(
                        "the items {first:?} and {key:?} both give the id {:?}; the id must \
                         differ for every item",
                        item.id
                    ),
                ));
            }
            if resources
                .iter()
                .any(|o| o.for_each.is_empty() && o.include.is_empty() && o.id == item.id)
            {
                return Err(fail(
                    "id",
                    format!(
                        "the item {key:?} gives the id {:?}, which another resource has",
                        item.id
                    ),
                ));
            }
            from.insert(item.id.clone(), key.clone());
            if !item.when.is_empty() {
                let keep = decide(&item.when, &item_scope).map_err(|why| fail("when", why))?;
                if !keep {
                    removed.push(Removed {
                        subject: format!("resource {:?}", item.id),
                        condition: item.when.clone(),
                    });
                    continue;
                }
                item.when = String::new();
            }
            bound.insert(item.id.clone(), each);
            out.push(item);
        }
    }
    Ok((out, bound))
}

/// Decides a condition in `scope`.
fn decide(text: &str, scope: &Scope) -> Result<bool, String> {
    Ok(condition(text)?.truth(scope)?)
}

/// Resolves a document against `data`: decides every condition and places
/// every interpolation.
///
/// The document must already be valid ([`crate::validate`]); what is checked
/// here is only what needs the data. The first thing that cannot be decided
/// is an error, never a guess.
///
/// No secret is fetched: one placed in a param is only named there, and a
/// condition that must decide on one is an error.
pub fn resolve(doc: &Document, data: &Data) -> Result<Resolution, Error> {
    resolve_with(doc, data, &Secrets::declared(doc))
}

/// [`resolve`], with the document's secrets as far as they have been
/// fetched. The resolved document's params hold only which secret is meant;
/// `secrets` must outlive every use of them.
pub fn resolve_with(doc: &Document, data: &Data, secrets: &Secrets) -> Result<Resolution, Error> {
    resolve_for(doc, data, secrets, &|_| Vec::new())
}

/// [`resolve_with`], for the target the document turns out to name.
/// `escapes_for` gives, by target name, the openings of that tool's own
/// expression syntax that a placed value must not form (what its plugin
/// declares); the target is decided first, and every value placed after it
/// is made literal for that tool as well as for Meridian's `${`.
pub fn resolve_for(
    doc: &Document,
    data: &Data,
    secrets: &Secrets,
    escapes_for: &dyn Fn(&str) -> Vec<PlacedEscape>,
) -> Result<Resolution, Error> {
    let pos = doc.position().clone();
    // An instance reads its endpoint, and its own data when it has some.
    let data = &*crate::inventory::data_for(doc, data);

    if !doc.when().is_empty() {
        let scope = declarations(doc, data, secrets, Some(&needed_by_when(doc)))?;
        let keep =
            decide(doc.when(), &scope).map_err(|why| Error::new(pos.clone(), "spec.when", why))?;
        if !keep {
            return Ok(Resolution::Skipped {
                condition: doc.when().to_owned(),
            });
        }
    }
    let scope = declarations(doc, data, secrets, None)?;

    // The target first: what the tool's own expressions look like depends
    // on it, and every value placed below is made literal for that tool.
    let mut document = doc.clone();
    let placed = |text: &mut String, path: &str| {
        place_text(text, &scope, None).map_err(|why| Error::new(pos.clone(), path, why))
    };
    match &mut document {
        Document::Infrastructure(d) => placed(&mut d.spec.target, "spec.target")?,
        Document::ResourceSet(d) => placed(&mut d.spec.target, "spec.target")?,
    }
    if document.target().is_empty() {
        return Err(Error::new(
            pos.clone(),
            "spec.target",
            "the interpolation gives empty text, and a document needs a target",
        ));
    }
    let escapes = escapes_for(document.target());

    let mut removed = Vec::new();
    let (expanded, bound) = expand(doc.resources(), &scope, &mut removed)?;
    let (expanded, scopes) = instantiate(
        expanded,
        &bound,
        &scope,
        doc.composites(),
        data,
        secrets,
        &mut removed,
        0,
    )?;
    let left_out: std::collections::HashSet<String> = removed
        .iter()
        .filter_map(|r| {
            r.subject
                .strip_prefix("resource \"")
                .and_then(|s| s.strip_suffix('"'))
        })
        .map(str::to_owned)
        .collect();
    let mut resources = condition::prune_in(&expanded, &scope, &mut removed, &left_out)?;
    for r in &mut resources {
        let i = r.index;
        let scope = scopes.get(&r.id).unwrap_or(&scope);
        let path = format!("spec.resources[{i}]");
        let fail = |at: String, why: String| {
            Error::new(r.pos.clone(), at, format!("resource {:?}: {why}", r.id))
        };
        if r.included {
            // Data, not document text: nothing in it is an interpolation
            // or a reference, and nothing opens one of the tool's own.
            r.params = std::mem::take(&mut r.params)
                .into_iter()
                .map(|(name, value)| (name, meridian_expr::literal_value(value, &escapes)))
                .collect();
            continue;
        }
        place_text(&mut r.state, scope, None).map_err(|why| fail(format!("{path}.state"), why))?;
        // The identifier is written into the tool's own file, so what is
        // placed in it is made literal for that tool, as a param is.
        place_text(&mut r.adopt, scope, Some(&escapes))
            .map_err(|why| fail(format!("{path}.adopt"), why))?;
        let mut params = BTreeMap::new();
        for (name, value) in &r.params {
            let at = format!("{path}.params.{name}");
            let value =
                place(value, scope, Some(&escapes), &at).map_err(|(at, why)| fail(at, why))?;
            params.insert(name.clone(), value);
        }
        r.params = params;
    }

    let mut settings = BTreeMap::new();
    for (name, value) in doc.settings() {
        let at = format!("spec.settings.{name}");
        let value = place(value, &scope, Some(&escapes), &at)
            .map_err(|(at, why)| Error::new(pos.clone(), at, why))?;
        settings.insert(name.clone(), value);
    }

    // A credential's secret fields become the secrets they read, which the
    // resolved document holds as slots and never as values; its plain
    // fields are placed as text.
    let credentials = match &document {
        Document::Infrastructure(d) => &d.spec.credentials,
        Document::ResourceSet(d) => &d.spec.credentials,
    };
    let mut resolved_credentials = Vec::with_capacity(credentials.len());
    for (i, credential) in credentials.iter().enumerate() {
        let mut credential = credential.clone();
        let path = format!("spec.credentials[{i}]");
        let kind = credential.kind();
        for (field, value) in &mut credential.fields {
            let at = format!("{path}.{field}");
            let is_secret = kind.is_some_and(|k| k.is_secret(field));
            if is_secret {
                let read = place(value, &scope, None, &at)
                    .map_err(|(at, why)| Error::new(credential.pos.clone(), at, why))?;
                if !matches!(read, Value::Secret(_)) {
                    return Err(Error::new(
                        credential.pos.clone(),
                        at,
                        format!(
                            "{field} reads a secret, and the expression gives {}",
                            read.describe()
                        ),
                    ));
                }
                *value = read;
            } else if let Value::String(text) = value {
                place_text(text, &scope, None).map_err(|why| {
                    Error::new(
                        credential.pos.clone(),
                        at,
                        if why == NOT_FOR_SECRETS {
                            format!(
                                "{field} is not secret: it reaches the tool in the open, so a \
                                 secret cannot be placed in it"
                            )
                        } else {
                            why
                        },
                    )
                })?;
            }
        }
        resolved_credentials.push(credential);
    }

    match &mut document {
        Document::Infrastructure(d) => {
            placed(&mut d.spec.target_version, "spec.targetVersion")?;
            d.spec.resources = resources;
            d.spec.credentials = resolved_credentials;
            d.spec.settings = settings;
            d.spec.outputs = outputs(&d.spec.outputs, &scope, &escapes, &mut removed)?;
            clear(
                &mut d.spec.when,
                &mut d.spec.variables,
                &mut d.spec.conditions,
            );
            d.spec.secrets.clear();
            labels(&mut d.metadata.labels, &scope, &pos)?;
        }
        Document::ResourceSet(d) => {
            placed(&mut d.spec.target_version, "spec.targetVersion")?;
            d.spec.resources = resources;
            d.spec.credentials = resolved_credentials;
            d.spec.settings = settings;
            if let Some(th) = &mut d.spec.target_host {
                place_text(&mut th.host, &scope, None)
                    .map_err(|why| Error::new(th.pos.clone(), "spec.targetHost.host", why))?;
                // A host written inline was checked by validate; one that
                // an interpolation placed is checked now, before any tool is
                // pointed at it.
                if th.from == TARGET_HOST_FROM_INLINE {
                    meridian_value::host::check(&th.host)
                        .map_err(|why| Error::new(th.pos.clone(), "spec.targetHost.host", why))?;
                }
            }
            clear(
                &mut d.spec.when,
                &mut d.spec.variables,
                &mut d.spec.conditions,
            );
            d.spec.secrets.clear();
            labels(&mut d.metadata.labels, &scope, &pos)?;
        }
    }
    Ok(Resolution::Kept {
        document: Box::new(document),
        removed,
    })
}

/// The labels a document has once its interpolations are placed: what a
/// label selector matches against.
pub fn resolved_labels(doc: &Document, data: &Data) -> Result<BTreeMap<String, String>, Error> {
    let data = &*crate::inventory::data_for(doc, data);
    let mut found = doc.labels().clone();
    if found.values().any(|v| has_interpolation(v)) {
        let scope = declarations(doc, data, &Secrets::declared(doc), None)?;
        labels(&mut found, &scope, doc.position())?;
    }
    Ok(found)
}

fn labels(
    labels: &mut BTreeMap<String, String>,
    scope: &Scope,
    pos: &Position,
) -> Result<(), Error> {
    for (key, value) in labels.iter_mut() {
        place_text(value, scope, None)
            .map_err(|why| Error::new(pos.clone(), format!("metadata.labels.{key}"), why))?;
    }
    Ok(())
}

/// A resolved document carries nothing left to decide.
fn clear(
    when: &mut String,
    variables: &mut BTreeMap<String, Value>,
    conditions: &mut BTreeMap<String, String>,
) {
    when.clear();
    variables.clear();
    conditions.clear();
}

fn outputs(
    outputs: &[Output],
    scope: &Scope,
    escapes: &[PlacedEscape],
    removed: &mut Vec<Removed>,
) -> Result<Vec<Output>, Error> {
    let mut kept = Vec::with_capacity(outputs.len());
    for (i, o) in outputs.iter().enumerate() {
        let path = format!("spec.outputs[{i}]");
        let fail = |at: String, why: String| {
            Error::new(o.pos.clone(), at, format!("output {:?}: {why}", o.name))
        };
        if !o.when.is_empty() {
            let keep = decide(&o.when, scope).map_err(|why| fail(format!("{path}.when"), why))?;
            if !keep {
                removed.push(Removed {
                    subject: format!("output {:?}", o.name),
                    condition: o.when.clone(),
                });
                continue;
            }
        }
        let mut o = o.clone();
        o.when.clear();
        place_text(&mut o.value, scope, Some(escapes))
            .map_err(|why| fail(format!("{path}.value"), why))?;
        kept.push(o);
    }
    Ok(kept)
}
