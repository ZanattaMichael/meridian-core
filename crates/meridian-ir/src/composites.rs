//! `kind: Composite`: a named group of resources with parameters, used in a
//! document as one resource (plan 8, issue 448 part 5).
//!
//! Loading checks each composite on its own and attaches to each document
//! the composites its resources use, with those they use in turn, so a
//! document carries what resolving it needs. Resolving expands every
//! instance into plain resources, before anything is sorted or compiled: a
//! plugin never learns a composite existed.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Error, ErrorList};
use crate::types::{Composite, Document};

/// The deepest composites may be used inside one another.
pub const MAX_DEPTH: usize = 16;

/// The most resources one document may expand to, through `forEach` and
/// composites together, so repeats inside repeats cannot exhaust memory.
pub const MAX_RESOURCES: usize = 50_000;

/// The composites `resources` use directly.
fn used(composite: &Composite) -> impl Iterator<Item = &str> {
    composite
        .resources
        .iter()
        .filter(|r| !r.composite.is_empty())
        .map(|r| r.composite.as_str())
}

/// A composite that uses itself, directly or through others: the circle,
/// from `start`.
fn circle<'c>(
    start: &'c str,
    by_name: &BTreeMap<&'c str, &'c Composite>,
    path: &mut Vec<&'c str>,
) -> Option<Vec<&'c str>> {
    if let Some(at) = path.iter().position(|n| *n == start) {
        let mut found = path[at..].to_vec();
        found.push(start);
        return Some(found);
    }
    let composite = by_name.get(start)?;
    path.push(start);
    for next in used(composite) {
        if let Some(found) = circle(next, by_name, path) {
            return Some(found);
        }
    }
    path.pop();
    None
}

/// Checks the run's composites, then attaches to each document the ones it
/// uses.
pub fn attach(composites: &[Composite], documents: &mut [Document]) -> Result<(), ErrorList> {
    let mut errs = ErrorList::new();
    let mut by_name: BTreeMap<&str, &Composite> = BTreeMap::new();
    for c in composites {
        if c.name.is_empty() {
            errs.push(Error::new(
                c.pos.clone(),
                "metadata.name",
                "missing required field",
            ));
            continue;
        }
        if let Some(first) = by_name.insert(&c.name, c) {
            errs.push(Error::new(
                c.pos.clone(),
                "metadata.name",
                format!(
                    "duplicate Composite document name {:?} (first declared at {})",
                    c.name, first.pos
                ),
            ));
        }
    }
    let known = |name: &str| -> String {
        if by_name.is_empty() {
            format!("unknown composite {name:?} (the run has no Composite document)")
        } else {
            let names: Vec<&str> = by_name.keys().copied().collect();
            format!(
                "unknown composite {name:?} (the run's composites: {})",
                names.join(", ")
            )
        }
    };
    let mut reported = BTreeSet::new();
    for c in composites {
        crate::resolve::check_composite(c, &mut errs);
        for (i, r) in c.resources.iter().enumerate() {
            if !r.composite.is_empty() && !by_name.contains_key(r.composite.as_str()) {
                errs.push(Error::new(
                    r.pos.clone(),
                    format!("spec.resources[{i}].composite"),
                    known(&r.composite),
                ));
            }
        }
        if let Some(found) = circle(&c.name, &by_name, &mut Vec::new()) {
            let key: BTreeSet<&str> = found.iter().copied().collect();
            if reported.insert(key) {
                errs.push(Error::new(
                    c.pos.clone(),
                    "spec.resources",
                    format!(
                        "composite {:?} uses itself, directly or through another, so it could \
                         never be expanded: {}",
                        c.name,
                        found.join(" -> ")
                    ),
                ));
            }
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }

    // What a document gets wrong in using one is for validate to say, with
    // the rest of what is wrong with the document.
    for doc in documents.iter_mut() {
        let mut needed: BTreeMap<String, Composite> = BTreeMap::new();
        let mut waiting: Vec<&str> = doc
            .resources()
            .iter()
            .filter_map(|r| by_name.get(r.composite.as_str()))
            .map(|c| c.name.as_str())
            .collect();
        while let Some(name) = waiting.pop() {
            if needed.contains_key(name) {
                continue;
            }
            let c = by_name[name];
            waiting.extend(used(c));
            needed.insert(name.to_owned(), c.clone());
        }
        match doc {
            Document::Infrastructure(d) => d.spec.composites = needed,
            Document::ResourceSet(d) => d.spec.composites = needed,
        }
    }
    Ok(())
}

/// What is wrong with how a document uses composites: one it names that the
/// run does not have, and one that is not for the document's target.
pub(crate) fn check_uses(doc: &Document, errs: &mut ErrorList) {
    let target = doc.target();
    for (i, r) in doc.resources().iter().enumerate() {
        if r.composite.is_empty() {
            continue;
        }
        let at = format!("spec.resources[{i}].composite");
        match doc.composites().get(&r.composite) {
            None => errs.push(Error::new(
                r.pos.clone(),
                at,
                format!(
                    "unknown composite {:?}: no Composite document of the run is named so",
                    r.composite
                ),
            )),
            // A target placed from data is checked once it is known.
            Some(c)
                if !c.targets.is_empty()
                    && !meridian_expr::has_interpolation(target)
                    && !c.targets.iter().any(|t| t == target) =>
            {
                errs.push(Error::new(
                    r.pos.clone(),
                    at,
                    format!(
                        "composite {:?} is for {}, and this document's target is {target}",
                        c.name,
                        c.targets.join(", ")
                    ),
                ))
            }
            Some(_) => {}
        }
    }
}
