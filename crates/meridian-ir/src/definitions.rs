//! `kind: Definitions`: declarations every document of the run shares
//! (decision 0100).
//!
//! A run's `Definitions` documents are one scope, around every document. A
//! name is declared once among them. A document sees each shared
//! declaration as its own; one it declares itself is used instead, and the
//! run says so, unless the shared one is `final`, which refuses it.

use std::collections::BTreeMap;

use crate::error::{Error, ErrorList, Position};
use crate::types::{Credential, Definitions, Document, Secret};
use meridian_value::Value;

/// The kinds of declaration, as `final` and the messages name them, with the
/// field each is written under.
const KINDS: &[(&str, &str)] = &[
    ("parameter", "parameters"),
    ("function", "functions"),
    ("variable", "variables"),
    ("condition", "conditions"),
    ("secret", "secrets"),
    ("credential", "credentials"),
];

/// The names a `Definitions` document declares, of one kind.
fn declared<'d>(def: &'d Definitions, kind: &str) -> Vec<&'d str> {
    match kind {
        "parameter" => def.parameters.keys().map(String::as_str).collect(),
        "function" => def.functions.keys().map(String::as_str).collect(),
        "variable" => def.variables.keys().map(String::as_str).collect(),
        "condition" => def.conditions.keys().map(String::as_str).collect(),
        "secret" => def.secrets.iter().map(|s| s.name.as_str()).collect(),
        _ => def.credentials.iter().map(|c| c.name.as_str()).collect(),
    }
}

/// A document's declarations, to read and to add to.
struct Spec<'a> {
    parameters: &'a mut BTreeMap<String, Value>,
    functions: &'a mut BTreeMap<String, Value>,
    variables: &'a mut BTreeMap<String, Value>,
    conditions: &'a mut BTreeMap<String, String>,
    secrets: &'a mut Vec<Secret>,
    credentials: &'a mut Vec<Credential>,
}

fn spec(doc: &mut Document) -> (Spec<'_>, Position) {
    match doc {
        Document::Infrastructure(d) => (
            Spec {
                parameters: &mut d.spec.parameters,
                functions: &mut d.spec.functions,
                variables: &mut d.spec.variables,
                conditions: &mut d.spec.conditions,
                secrets: &mut d.spec.secrets,
                credentials: &mut d.spec.credentials,
            },
            d.pos.clone(),
        ),
        Document::ResourceSet(d) => (
            Spec {
                parameters: &mut d.spec.parameters,
                functions: &mut d.spec.functions,
                variables: &mut d.spec.variables,
                conditions: &mut d.spec.conditions,
                secrets: &mut d.spec.secrets,
                credentials: &mut d.spec.credentials,
            },
            d.pos.clone(),
        ),
    }
}

impl Spec<'_> {
    /// Where the document declares `name` of `kind`, when it does, as the
    /// path and the position to report.
    fn own(&self, kind: &str, name: &str, doc: &Position) -> Option<(String, Position)> {
        let keyed =
            |field: &str, has: bool| has.then(|| (format!("spec.{field}.{name}"), doc.clone()));
        match kind {
            "parameter" => keyed("parameters", self.parameters.contains_key(name)),
            "function" => keyed("functions", self.functions.contains_key(name)),
            "variable" => keyed("variables", self.variables.contains_key(name)),
            "condition" => keyed("conditions", self.conditions.contains_key(name)),
            "secret" => self.secrets.iter().position(|s| s.name == name).map(|i| {
                (
                    format!("spec.secrets[{i}].name"),
                    self.secrets[i].pos.clone(),
                )
            }),
            _ => self
                .credentials
                .iter()
                .position(|c| c.name == name)
                .map(|i| {
                    (
                        format!("spec.credentials[{i}].name"),
                        self.credentials[i].pos.clone(),
                    )
                }),
        }
    }

    /// Adds the shared declaration of `name`.
    fn take(&mut self, def: &Definitions, kind: &str, name: &str) {
        match kind {
            "parameter" => {
                self.parameters
                    .insert(name.to_owned(), def.parameters[name].clone());
            }
            "function" => {
                self.functions
                    .insert(name.to_owned(), def.functions[name].clone());
            }
            "variable" => {
                self.variables
                    .insert(name.to_owned(), def.variables[name].clone());
            }
            "condition" => {
                self.conditions
                    .insert(name.to_owned(), def.conditions[name].clone());
            }
            "secret" => {
                if let Some(s) = def.secrets.iter().find(|s| s.name == name) {
                    self.secrets.push(s.clone());
                }
            }
            _ => {
                if let Some(c) = def.credentials.iter().find(|c| c.name == name) {
                    self.credentials.push(c.clone());
                }
            }
        }
    }
}

/// Checks the run's `Definitions` documents, then reads their declarations
/// into every document. Gives a note for each declaration a document uses
/// over a shared one, or every problem.
pub fn apply(
    definitions: &[Definitions],
    documents: &mut [Document],
) -> Result<Vec<String>, ErrorList> {
    let mut errs = ErrorList::new();
    let mut named: BTreeMap<&str, &Definitions> = BTreeMap::new();
    let mut owners: BTreeMap<(&str, &str), &Definitions> = BTreeMap::new();
    for def in definitions {
        if def.name.is_empty() {
            errs.push(Error::new(
                def.pos.clone(),
                "metadata.name",
                "missing required field",
            ));
        } else if let Some(first) = named.insert(&def.name, def) {
            errs.push(Error::new(
                def.pos.clone(),
                "metadata.name",
                format!(
                    "duplicate Definitions document name {:?} (first declared at {})",
                    def.name, first.pos
                ),
            ));
        }
        crate::resolve::check_definitions(def, &mut errs);
        for (kind, field) in KINDS {
            for name in declared(def, kind) {
                if let Some(first) = owners.insert((kind, name), def) {
                    errs.push(Error::new(
                        def.pos.clone(),
                        format!("spec.{field}.{name}"),
                        format!(
                            "{kind} {name:?} is declared by Definitions {:?} ({}) as well: a \
                             name is declared once among a run's Definitions",
                            first.name, first.pos
                        ),
                    ));
                }
            }
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }

    let mut notes = Vec::new();
    for doc in documents.iter_mut() {
        let doc_name = doc.name().to_owned();
        let (mut spec, at) = spec(doc);
        for ((kind, name), def) in &owners {
            match spec.own(kind, name, &at) {
                Some((path, pos)) if def.finals.contains(&(*kind, (*name).to_owned())) => {
                    errs.push(Error::new(
                        pos,
                        path,
                        format!(
                            "{name:?} is final in Definitions {:?} ({}) and cannot be set again \
                             here",
                            def.name, def.pos
                        ),
                    ));
                }
                Some(_) => notes.push(format!(
                    "{kind} {name:?} of Definitions {:?} ({}) is overridden by document {doc_name:?} \
                     ({at})",
                    def.name, def.pos
                )),
                None => spec.take(def, kind, name),
            }
        }
    }
    errs.finish(notes)
}
