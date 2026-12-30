//! Composites and functions a module ships, named `<module>::<name>`
//! (issue 448 part 5, decision 0103).
//!
//! A module's `composites/` holds `Composite` documents and its
//! `functions/` holds `Definitions` documents with only `functions`. Each
//! is known to a run as `<module>::<name>`: an instance names one in
//! `composite:`, and a document takes a function in with
//! `name: {from: <module>::<function>}`. Inside a module, a composite names
//! the module's others by their plain name.
//!
//! What a module ships means the same in every project: a shipped function
//! reads only its arguments and `meridian`, as a composite reads only its
//! parameters.

use std::collections::BTreeMap;
use std::path::Path;

use meridian_expr::Expr;
use meridian_value::Value;

use crate::error::{Error, ErrorList, Position};
use crate::types::{Composite, Definitions, Document};

/// The separator between a module's name and what it ships.
pub const SEPARATOR: &str = "::";

/// What the run's modules ship, by `<module>::<name>`.
#[derive(Clone, Debug, Default)]
pub struct Shipped {
    pub composites: Vec<Composite>,
    pub functions: BTreeMap<String, Value>,
}

/// Whether `name` is written as something a module ships.
pub fn is_shipped(name: &str) -> bool {
    name.contains(SEPARATOR)
}

/// Whether anything in what was read names something a module ships, so
/// that the modules need opening.
pub fn wanted(
    documents: &[Document],
    definitions: &[Definitions],
    composites: &[Composite],
) -> bool {
    let imports =
        |functions: &BTreeMap<String, Value>| functions.values().any(|f| from(f).is_some());
    documents
        .iter()
        .any(|d| imports(d.functions()) || d.resources().iter().any(|r| is_shipped(&r.composite)))
        || definitions.iter().any(|d| imports(&d.functions))
        || composites
            .iter()
            .any(|c| imports(&c.functions) || c.resources.iter().any(|r| is_shipped(&r.composite)))
}

/// The `<module>::<name>` a function written `{from: ...}` takes in.
fn from(function: &Value) -> Option<&str> {
    match function {
        Value::Map(m) if m.len() == 1 => match m.get("from") {
            Some(Value::String(s)) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// Files of a module's directory with the `.yaml` or `.yml` extension, in
/// name order.
fn yaml_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "yaml" || e == "yml"))
        .collect();
    files.sort();
    files
}

/// Reads what the module `name`, at `root`, ships.
pub fn read(name: &str, root: &Path, into: &mut Shipped) -> Result<(), ErrorList> {
    let mut errs = ErrorList::new();
    let mut composites = Vec::new();
    for file in yaml_files(&root.join("composites")) {
        match crate::parse::parse_file_all(&file) {
            Ok(stream) => {
                if let Some(doc) = stream.documents.first() {
                    errs.push(Error::new(
                        doc.position().clone(),
                        "kind",
                        "a module's composites/ holds only Composite documents",
                    ));
                }
                if let Some(d) = stream.definitions.first() {
                    errs.push(Error::new(
                        d.pos.clone(),
                        "kind",
                        "a module's composites/ holds only Composite documents; functions go in \
                         functions/",
                    ));
                }
                composites.extend(stream.composites);
            }
            Err(e) => errs.extend(e),
        }
    }
    let own: Vec<String> = composites.iter().map(|c| c.name.clone()).collect();
    for mut c in composites {
        for r in &mut c.resources {
            if own.contains(&r.composite) {
                r.composite = format!("{name}{SEPARATOR}{}", r.composite);
            }
        }
        c.name = format!("{name}{SEPARATOR}{}", c.name);
        into.composites.push(c);
    }
    for file in yaml_files(&root.join("functions")) {
        match crate::parse::parse_file_all(&file) {
            Ok(stream) => {
                let first = stream
                    .documents
                    .first()
                    .map(|d| d.position().clone())
                    .or_else(|| stream.composites.first().map(|c| c.pos.clone()));
                if let Some(pos) = first {
                    errs.push(Error::new(
                        pos,
                        "kind",
                        "a module's functions/ holds only Definitions documents with functions",
                    ));
                }
                for d in stream.definitions {
                    let others = !d.parameters.is_empty()
                        || !d.variables.is_empty()
                        || !d.conditions.is_empty()
                        || !d.secrets.is_empty()
                        || !d.credentials.is_empty()
                        || !d.requires.is_empty();
                    if others {
                        errs.push(Error::new(
                            d.pos.clone(),
                            "spec",
                            "a Definitions document in a module's functions/ holds only \
                             functions",
                        ));
                    }
                    for (f, body) in d.functions {
                        if let Err(why) = sealed(&body) {
                            errs.push(Error::new(
                                d.pos.clone(),
                                format!("spec.functions.{f}"),
                                why,
                            ));
                            continue;
                        }
                        let key = format!("{name}{SEPARATOR}{f}");
                        if into.functions.insert(key.clone(), body).is_some() {
                            errs.push(Error::new(
                                d.pos.clone(),
                                format!("spec.functions.{f}"),
                                format!("the module ships the function {key:?} twice"),
                            ));
                        }
                    }
                }
            }
            Err(e) => errs.extend(e),
        }
    }
    errs.finish(())
}

/// A shipped function reads its arguments and `meridian` only, and takes
/// no other function in.
fn sealed(body: &Value) -> Result<(), String> {
    if from(body).is_some() {
        return Err("a shipped function is written out, not taken in from another".to_owned());
    }
    let Some(Value::String(result)) = (match body {
        Value::Map(m) => m.get("result"),
        _ => None,
    }) else {
        // The function's own checks name what is missing.
        return Ok(());
    };
    let expr = Expr::parse(result).map_err(|e| e.to_string())?;
    match expr
        .roots()
        .into_iter()
        .find(|r| matches!(r.as_str(), "data" | "param"))
    {
        Some(root) => Err(format!(
            "a shipped function reads only its arguments and meridian, so it means the same in \
             every project; pass {root} in as an argument"
        )),
        None => Ok(()),
    }
}

/// Puts in place each function written `{from: <module>::<name>}`.
pub(crate) fn take_in(
    functions: &mut BTreeMap<String, Value>,
    shipped: &Shipped,
    pos: &Position,
    errs: &mut ErrorList,
) {
    for (name, body) in functions.iter_mut() {
        let Some(wanted) = from(body).map(str::to_owned) else {
            continue;
        };
        match shipped.functions.get(&wanted) {
            Some(found) => *body = found.clone(),
            None => errs.push(Error::new(
                pos.clone(),
                format!("spec.functions.{name}.from"),
                match wanted.split_once(SEPARATOR) {
                    None => {
                        format!("{wanted:?}: a function from a module is written <module>::<name>")
                    }
                    Some((module, _)) => {
                        let has: Vec<&str> = shipped
                            .functions
                            .keys()
                            .filter_map(|k| k.strip_prefix(&format!("{module}{SEPARATOR}")))
                            .collect();
                        if has.is_empty() {
                            format!(
                                "unknown function {wanted:?}: no module of the project named \
                                 {module:?} ships functions"
                            )
                        } else {
                            format!(
                                "unknown function {wanted:?}: the module ships {}",
                                has.join(", ")
                            )
                        }
                    }
                },
            )),
        }
    }
}

/// Reads what every module, by name and directory, ships.
pub fn load(roots: &[(String, std::path::PathBuf)]) -> Result<Shipped, ErrorList> {
    let mut shipped = Shipped::default();
    let mut errs = ErrorList::new();
    for (name, root) in roots {
        if let Err(e) = read(name, root, &mut shipped) {
            errs.extend(e);
        }
    }
    let mut composites = std::mem::take(&mut shipped.composites);
    if let Err(e) = apply_composites(&shipped, &mut composites) {
        errs.extend(e);
    }
    shipped.composites = composites;
    errs.finish(shipped)
}

/// Puts in place, in each composite, the functions it takes in from a
/// module.
pub fn apply_composites(shipped: &Shipped, composites: &mut [Composite]) -> Result<(), ErrorList> {
    let mut errs = ErrorList::new();
    for c in composites {
        let pos = c.pos.clone();
        take_in(&mut c.functions, shipped, &pos, &mut errs);
    }
    errs.finish(())
}

/// Puts in place, in each document, the functions it takes in from a
/// module.
pub fn apply(shipped: &Shipped, documents: &mut [Document]) -> Result<(), ErrorList> {
    let mut errs = ErrorList::new();
    for d in documents {
        let pos = d.position().clone();
        take_in(d.functions_mut(), shipped, &pos, &mut errs);
    }
    errs.finish(())
}
