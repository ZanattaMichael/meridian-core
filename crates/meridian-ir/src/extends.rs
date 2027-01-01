//! `spec.extends`: a document written as an overlay on another of the run
//! (issue 448 part 6, decision 0106).
//!
//! The overlay names its base by `metadata.name`. The two are merged into
//! one document under the overlay's name; the base is then left out of the
//! run, unless it is not extended at all. A chain of overlays is followed;
//! a loop is an error. Resources are matched on `id`.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Error, ErrorList};
use crate::types::*;
use meridian_value::Value;

/// How long a chain of overlays may be.
pub const MAX_DEPTH: usize = 16;

/// Merges every document that `extends` another into one, and takes the
/// bases that were extended out of `documents`. Documents keep their order;
/// an overlay stands where it was written.
pub fn apply(documents: &mut Vec<Document>) -> Result<(), ErrorList> {
    let mut errs = ErrorList::new();
    if documents.iter().all(|d| extends_of(d).is_empty()) {
        for d in documents.iter() {
            removed_without_base(d, &mut errs);
        }
        return errs.finish(());
    }
    // Two documents of one name are an error of their own; the first is the
    // base, so a document an editor lends from another file never stands in
    // for one of the file's own.
    let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
    for (i, d) in documents.iter().enumerate() {
        by_name.entry(d.name().to_owned()).or_insert(i);
    }
    let mut bases = BTreeSet::new();
    let mut merged = Vec::with_capacity(documents.len());
    for d in documents.iter() {
        if extends_of(d).is_empty() {
            removed_without_base(d, &mut errs);
            merged.push(d.clone());
            continue;
        }
        match resolve(d, documents, &by_name, &mut Vec::new()) {
            Ok((doc, chain)) => {
                bases.extend(chain);
                merged.push(doc);
            }
            Err(e) => errs.push(e),
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    merged.retain(|d| !bases.contains(d.name()));
    *documents = merged;
    Ok(())
}

/// The name `document` extends; empty when none.
pub fn extends_of(document: &Document) -> &str {
    match document {
        Document::Infrastructure(d) => &d.spec.extends,
        Document::ResourceSet(d) => &d.spec.extends,
    }
}

fn resources_of(document: &Document) -> &[Resource] {
    match document {
        Document::Infrastructure(d) => &d.spec.resources,
        Document::ResourceSet(d) => &d.spec.resources,
    }
}

fn removed_without_base(document: &Document, errs: &mut ErrorList) {
    for (i, r) in resources_of(document).iter().enumerate() {
        if r.remove {
            errs.push(Error::new(
                r.pos.clone(),
                format!("spec.resources[{i}].remove"),
                format!(
                    "{:?}: remove drops a resource of the document this one extends, and it \
                     extends none",
                    r.id
                ),
            ));
        }
    }
}

/// The overlay merged onto its base chain, and the names of every base.
fn resolve(
    overlay: &Document,
    documents: &[Document],
    by_name: &BTreeMap<String, usize>,
    seen: &mut Vec<String>,
) -> Result<(Document, Vec<String>), Error> {
    let at = || overlay.position().clone();
    seen.push(overlay.name().to_owned());
    let name = extends_of(overlay);
    if name.is_empty() {
        removed_without_base_one(overlay)?;
        return Ok((overlay.clone(), Vec::new()));
    }
    if seen.iter().any(|s| s == name) {
        seen.push(name.to_owned());
        return Err(Error::new(
            at(),
            "spec.extends",
            format!(
                "the documents extend each other in a loop: {}",
                seen.join(" → ")
            ),
        ));
    }
    if seen.len() > MAX_DEPTH {
        return Err(Error::new(
            at(),
            "spec.extends",
            format!("a chain of extends is at most {MAX_DEPTH} documents long"),
        ));
    }
    let Some(&i) = by_name.get(name) else {
        return Err(Error::new(
            at(),
            "spec.extends",
            format!("{name:?}: no document of that name is in the run"),
        ));
    };
    let base = &documents[i];
    if base.kind() != overlay.kind() {
        return Err(Error::new(
            at(),
            "spec.extends",
            format!(
                "{name:?} is a {}, and this document is a {}: a document extends one of its \
                 own kind",
                base.kind(),
                overlay.kind()
            ),
        ));
    }
    let (base, mut chain) = resolve(base, documents, by_name, seen)?;
    chain.push(name.to_owned());
    Ok((merge(base, overlay)?, chain))
}

fn removed_without_base_one(document: &Document) -> Result<(), Error> {
    let mut errs = ErrorList::new();
    removed_without_base(document, &mut errs);
    match errs.into_iter().next() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// The fields both kinds share: a scalar the overlay sets is used over the
/// base's; a named entry the overlay declares replaces the base's.
macro_rules! merge_common {
    ($b:expr, $o:expr, $base:expr, $at:expr) => {{
        let o = &$o;
        let b = &mut $b;
        // A base's `final` declaration stays as the base wrote it.
        let declared = o
            .parameters
            .keys()
            .map(|n| ("parameter", n.clone(), "spec.parameters"))
            .chain(
                o.functions
                    .keys()
                    .map(|n| ("function", n.clone(), "spec.functions")),
            )
            .chain(
                o.variables
                    .keys()
                    .map(|n| ("variable", n.clone(), "spec.variables")),
            )
            .chain(
                o.conditions
                    .keys()
                    .map(|n| ("condition", n.clone(), "spec.conditions")),
            )
            .chain(
                o.secrets
                    .iter()
                    .map(|s| ("secret", s.name.clone(), "spec.secrets")),
            )
            .chain(
                o.credentials
                    .iter()
                    .map(|c| ("credential", c.name.clone(), "spec.credentials")),
            );
        for (kind, name, field) in declared {
            if b.finals.contains(&(kind, name.clone())) {
                return Err(Error::new(
                    $at.clone(),
                    format!("{field}.{name}"),
                    format!(
                        "{kind} {name:?} is final in document {:?}, which this one extends, and \
                         cannot be declared again here",
                        $base
                    ),
                ));
            }
        }
        b.finals.extend(o.finals.iter().cloned());
        for (to, from) in [
            (&mut b.target, &o.target),
            (&mut b.target_version, &o.target_version),
            (&mut b.when, &o.when),
        ] {
            if !from.is_empty() {
                *to = from.clone();
            }
        }
        b.parameters.extend(o.parameters.clone());
        b.functions.extend(o.functions.clone());
        b.variables.extend(o.variables.clone());
        b.conditions.extend(o.conditions.clone());
        b.requires.extend(o.requires.clone());
        b.settings = deep(
            Value::Map(std::mem::take(&mut b.settings)),
            &Value::Map(o.settings.clone()),
        )
        .into_map();
        b.secrets = by_key(&b.secrets, &o.secrets, |x| &x.name);
        b.credentials = by_key(&b.credentials, &o.credentials, |x| &x.name);
        b.imports = by_key(&b.imports, &o.imports, |x| &x.name);
    }};
}

fn merge(base: Document, overlay: &Document) -> Result<Document, Error> {
    let base_name = base.name().to_owned();
    let at = overlay.position().clone();
    Ok(match (base, overlay) {
        (Document::Infrastructure(mut b), Document::Infrastructure(o)) => {
            merge_common!(b.spec, o.spec, base_name, at);
            if o.spec.endpoint.is_some() {
                b.spec.endpoint = o.spec.endpoint.clone();
            }
            b.spec.outputs = by_key(&b.spec.outputs, &o.spec.outputs, |x| &x.name);
            b.spec.resources = resources(&b.spec.resources, &o.spec.resources)?;
            finish(&mut b.metadata, &o.metadata);
            b.spec.extends = String::new();
            b.api_version = o.api_version.clone();
            b.pos = o.pos.clone();
            Document::Infrastructure(b)
        }
        (Document::ResourceSet(mut b), Document::ResourceSet(o)) => {
            merge_common!(b.spec, o.spec, base_name, at);
            if o.spec.endpoint.is_some() {
                b.spec.endpoint = o.spec.endpoint.clone();
            }
            if o.spec.target_host.is_some() {
                b.spec.target_host = o.spec.target_host.clone();
            }
            b.spec.resources = resources(&b.spec.resources, &o.spec.resources)?;
            finish(&mut b.metadata, &o.metadata);
            b.spec.extends = String::new();
            b.api_version = o.api_version.clone();
            b.pos = o.pos.clone();
            Document::ResourceSet(b)
        }
        _ => unreachable!("kinds are compared before merging"),
    })
}

fn finish(base: &mut Metadata, overlay: &Metadata) {
    base.name = overlay.name.clone();
    base.labels.extend(overlay.labels.clone());
}

/// The base's entries with the overlay's of the same key in their place,
/// then the overlay's new ones.
fn by_key<T: Clone>(base: &[T], overlay: &[T], key: impl Fn(&T) -> &String) -> Vec<T> {
    let mut out: Vec<T> = base.to_vec();
    for o in overlay {
        match out.iter_mut().find(|b| key(b) == key(o)) {
            Some(b) => *b = o.clone(),
            None => out.push(o.clone()),
        }
    }
    out
}

/// Maps merge key by key; anything else the overlay gives replaces.
fn deep(base: Value, overlay: &Value) -> Value {
    match (base, overlay) {
        (Value::Map(mut b), Value::Map(o)) => {
            for (k, v) in o {
                let merged = match b.remove(k) {
                    Some(old) => deep(old, v),
                    None => v.clone(),
                };
                b.insert(k.clone(), merged);
            }
            Value::Map(b)
        }
        (_, o) => o.clone(),
    }
}

trait IntoMap {
    fn into_map(self) -> BTreeMap<String, Value>;
}

impl IntoMap for Value {
    fn into_map(self) -> BTreeMap<String, Value> {
        match self {
            Value::Map(m) => m,
            _ => BTreeMap::new(),
        }
    }
}

fn resources(base: &[Resource], overlay: &[Resource]) -> Result<Vec<Resource>, Error> {
    let mut out: Vec<Resource> = base.to_vec();
    for (i, o) in overlay.iter().enumerate() {
        let found = (!o.id.is_empty())
            .then(|| out.iter().position(|b| b.id == o.id))
            .flatten();
        match (found, o.remove) {
            (Some(at), true) => {
                if only_id_and_remove(o) {
                    out.remove(at);
                } else {
                    return Err(Error::new(
                        o.pos.clone(),
                        format!("spec.resources[{i}]"),
                        format!(
                            "{:?}: an entry that removes a resource gives only id and remove",
                            o.id
                        ),
                    ));
                }
            }
            (None, true) => {
                return Err(Error::new(
                    o.pos.clone(),
                    format!("spec.resources[{i}].remove"),
                    format!(
                        "{:?}: the document this one extends has no resource of that id",
                        o.id
                    ),
                ));
            }
            (Some(at), false) => {
                let b = &mut out[at];
                if !o.r#type.is_empty() && !b.r#type.is_empty() && o.r#type != b.r#type {
                    return Err(Error::new(
                        o.pos.clone(),
                        format!("spec.resources[{i}].type"),
                        format!(
                            "{:?} is a {} in the document this one extends: an overlay changes \
                             a resource's settings, not its type; remove it and add one of \
                             another id",
                            o.id, b.r#type
                        ),
                    ));
                }
                if !o.include.is_empty() {
                    return Err(Error::new(
                        o.pos.clone(),
                        format!("spec.resources[{i}].include"),
                        format!(
                            "{:?}: an overlay entry for a resource of the document this one \
                             extends cannot give include; add the include as an entry of its own",
                            o.id
                        ),
                    ));
                }
                refine(b, o);
            }
            (None, false) => out.push(o.clone()),
        }
    }
    for (index, r) in out.iter_mut().enumerate() {
        r.index = index;
    }
    Ok(out)
}

/// Whether an entry with `remove: true` gives nothing but its id.
fn only_id_and_remove(o: &Resource) -> bool {
    o.r#type.is_empty()
        && o.params.is_empty()
        && o.state.is_empty()
        && o.when.is_empty()
        && o.runtime_when.is_empty()
        && o.for_each.is_empty()
        && o.adopt.is_empty()
        && o.composite.is_empty()
        && o.include.is_empty()
        && o.with.is_none()
        && o.depends_on.is_empty()
        && o.notifies.is_empty()
}

/// Lays the overlay's entry for a resource over the base's: params (and an
/// instance's `with`) merge key by key, every other field it sets replaces.
fn refine(b: &mut Resource, o: &Resource) {
    for (to, from) in [
        (&mut b.r#type, &o.r#type),
        (&mut b.state, &o.state),
        (&mut b.when, &o.when),
        (&mut b.runtime_when, &o.runtime_when),
        (&mut b.for_each, &o.for_each),
        (&mut b.adopt, &o.adopt),
        (&mut b.composite, &o.composite),
    ] {
        if !from.is_empty() {
            *to = from.clone();
        }
    }
    b.params = deep(
        Value::Map(std::mem::take(&mut b.params)),
        &Value::Map(o.params.clone()),
    )
    .into_map();
    if let Some(with) = &o.with {
        b.with = Some(match b.with.take() {
            Some(old) => deep(old, with),
            None => with.clone(),
        });
    }
    if !o.depends_on.is_empty() {
        b.depends_on = o.depends_on.clone();
    }
    if !o.notifies.is_empty() {
        b.notifies = o.notifies.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn docs(text: &str) -> Vec<Document> {
        crate::parse("t.yaml", text.trim_end_matches("---\n").as_bytes()).unwrap()
    }

    fn infra(name: &str, extends: &str, body: &str) -> String {
        let extends = if extends.is_empty() {
            String::new()
        } else {
            format!("  extends: {extends}\n")
        };
        format!(
            "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: {name}\n  \
             labels: {{{name}: x}}\nspec:\n{extends}  target: terraform\n{body}---\n"
        )
    }

    #[test]
    fn settings_labels_outputs_and_with_merge_as_documented() {
        let base = infra(
            "base",
            "",
            "  settings: {backend: {kind: s3, bucket: a}}\n  outputs:\n    - {name: ip, value: a}\n    - {name: id, value: b}\n  resources:\n    - id: w\n      composite: site\n      with: {size: 1, tags: {a: 1}}\n",
        );
        let over = infra(
            "over",
            "base",
            "  settings: {backend: {bucket: b}}\n  outputs:\n    - {name: id, value: c}\n  resources:\n    - id: w\n      with: {tags: {b: 2}}\n",
        );
        let mut d = docs(&format!("{base}{over}"));
        apply(&mut d).unwrap();
        assert_eq!(d.len(), 1);
        let Document::Infrastructure(o) = &d[0] else {
            panic!()
        };
        assert_eq!(o.metadata.name, "over");
        assert_eq!(o.metadata.labels.len(), 2);
        assert!(o.spec.extends.is_empty());
        let backend = format!("{:?}", o.spec.settings["backend"]);
        assert!(
            backend.contains("s3") && backend.contains("\"b\""),
            "{backend}"
        );
        let outputs: Vec<_> = o
            .spec
            .outputs
            .iter()
            .map(|x| (&*x.name, &*x.value))
            .collect();
        assert_eq!(outputs, [("ip", "a"), ("id", "c")]);
        let with = format!("{:?}", o.spec.resources[0].with);
        assert!(
            with.contains("size") && with.contains("\"a\"") && with.contains("\"b\""),
            "{with}"
        );
        assert_eq!(o.spec.resources[0].composite, "site");
    }

    #[test]
    fn a_chain_longer_than_the_limit_is_refused() {
        let mut text = infra("d0", "", "  resources:\n    - {id: r, type: t}\n");
        for i in 1..=MAX_DEPTH + 1 {
            text.push_str(&infra(&format!("d{i}"), &format!("d{}", i - 1), ""));
        }
        let mut d = docs(&text);
        let e = apply(&mut d).unwrap_err().to_string();
        assert!(e.contains("at most 16 documents long"), "{e}");
    }

    #[test]
    fn a_document_extending_itself_is_a_loop() {
        let mut d = docs(&infra("a", "a", ""));
        let e = apply(&mut d).unwrap_err().to_string();
        assert!(e.contains("loop: a → a"), "{e}");
    }

    #[test]
    fn nothing_changes_without_extends() {
        let text = infra("a", "", "  resources:\n    - {id: r, type: t}\n");
        let mut d = docs(&text);
        let before = d.clone();
        apply(&mut d).unwrap();
        assert_eq!(d, before);
    }
}
