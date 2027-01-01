//! `kind: Inventory` and `spec.endpoints`: one ResourceSet run on many
//! hosts, one instance each (issue 448 part 6, decision 0108).
//!
//! The run's inventory lists its endpoints, with labels and vars, and
//! groups of them. A ResourceSet's `spec.endpoints` names the endpoints it
//! runs on; it is replaced by one document per endpoint, named
//! `<document>@<endpoint>`, whose `targetHost` is the endpoint and whose
//! expressions read `endpoint.*`.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Error, ErrorList};
use crate::select::Selector;
use crate::types::*;
use meridian_value::Value;

/// What separates a document's name from its endpoint's in an instance's.
pub const INSTANCE_SEPARATOR: char = '@';

/// The most endpoints one inventory may hold.
pub const MAX_ENDPOINTS: usize = 10_000;

/// Whether `name` can name an endpoint or a group: what a document name
/// takes, so an instance's name is one too.
fn name_ok(name: &str) -> bool {
    crate::validate::document_name_ok(name)
}

/// Checks the run's inventories and replaces each ResourceSet that names
/// endpoints with its instances, in place, in the inventory's order.
pub fn apply(inventories: &[Inventory], documents: &mut Vec<Document>) -> Result<(), ErrorList> {
    let mut errs = ErrorList::new();
    for d in documents.iter() {
        if d.name().contains(INSTANCE_SEPARATOR) {
            errs.push(Error::new(
                d.position().clone(),
                "metadata.name",
                format!(
                    "{:?}: @ joins a document's name to an endpoint's in the name of an \
                     instance; give the document a name of its own",
                    d.name()
                ),
            ));
        }
    }
    if inventories.len() > 1 {
        let names: Vec<&str> = inventories.iter().map(|i| i.name.as_str()).collect();
        errs.push(Error::new(
            inventories[1].pos.clone(),
            "kind",
            format!(
                "a run reads one Inventory, and this one has {}: {}",
                names.len(),
                names.join(", ")
            ),
        ));
    }
    let inventory = inventories.first();
    if let Some(inv) = inventory {
        check(inv, &mut errs);
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    let groups = inventory.map(members).unwrap_or_default();
    let mut out = Vec::with_capacity(documents.len());
    for d in documents.drain(..) {
        let Document::ResourceSet(rs) = &d else {
            out.push(d);
            continue;
        };
        let Some(selection) = &rs.spec.endpoints else {
            out.push(d);
            continue;
        };
        let at = |path: &str, why: String| Error::new(selection.pos.clone(), path, why);
        if rs.spec.target_host.is_some() {
            errs.push(at(
                "spec.endpoints",
                "a document runs on its targetHost or on endpoints, not both".to_owned(),
            ));
            continue;
        }
        if let Err(why) = assign_path(&selection.assign) {
            errs.push(at("spec.endpoints.assign", why));
            continue;
        }
        let Some(inv) = inventory else {
            errs.push(at(
                "spec.endpoints",
                "the run has no Inventory: add a kind: Inventory document that lists the \
                 endpoints"
                    .to_owned(),
            ));
            continue;
        };
        match select(inv, &groups, selection) {
            Ok(chosen) if chosen.is_empty() => errs.push(at(
                "spec.endpoints",
                format!("selects no endpoint of the inventory {:?}", inv.name),
            )),
            Ok(chosen) => {
                for e in chosen {
                    out.push(Document::ResourceSet(instance(rs, e, inv, &groups)));
                }
            }
            Err((path, why)) => errs.push(at(&path, why)),
        }
    }
    *documents = out;
    errs.finish(())
}

fn check(inv: &Inventory, errs: &mut ErrorList) {
    if inv.endpoints.len() > MAX_ENDPOINTS {
        errs.push(Error::new(
            inv.pos.clone(),
            "spec.endpoints",
            format!("an inventory holds at most {MAX_ENDPOINTS} endpoints"),
        ));
    }
    let mut seen = BTreeSet::new();
    for (i, e) in inv.endpoints.iter().enumerate() {
        let path = format!("spec.endpoints[{i}]");
        if e.name.is_empty() {
            errs.push(Error::new(
                e.pos.clone(),
                format!("{path}.name"),
                "missing required field",
            ));
        } else if !name_ok(&e.name) {
            errs.push(Error::new(
                e.pos.clone(),
                format!("{path}.name"),
                format!(
                    "{:?} cannot name an endpoint: it becomes part of an instance's name, so it \
                     starts with a letter or a digit and holds only letters, digits, `.`, `_` \
                     and `-`",
                    e.name
                ),
            ));
        } else if !seen.insert(e.name.as_str()) {
            errs.push(Error::new(
                e.pos.clone(),
                format!("{path}.name"),
                format!("{:?} is the name of another endpoint", e.name),
            ));
        }
        let host = if e.address.is_empty() {
            &e.name
        } else {
            &e.address
        };
        if let Err(why) = host_ok(host) {
            errs.push(Error::new(e.pos.clone(), format!("{path}.address"), why));
        }
    }
    let mut group_names = BTreeSet::new();
    for (i, g) in inv.groups.iter().enumerate() {
        let path = format!("spec.groups[{i}]");
        if g.name.is_empty() {
            errs.push(Error::new(
                g.pos.clone(),
                format!("{path}.name"),
                "missing required field",
            ));
        } else if !group_names.insert(g.name.as_str()) {
            errs.push(Error::new(
                g.pos.clone(),
                format!("{path}.name"),
                format!("{:?} is the name of another group", g.name),
            ));
        }
        for (j, m) in g.members.iter().enumerate() {
            if !seen.contains(m.as_str()) {
                errs.push(Error::new(
                    g.pos.clone(),
                    format!("{path}.members[{j}]"),
                    format!("{m:?}: the inventory has no endpoint of that name"),
                ));
            }
        }
        if !g.selector.is_empty() {
            if let Err(why) = Selector::parse(&g.selector) {
                errs.push(Error::new(g.pos.clone(), format!("{path}.selector"), why));
            }
        }
        if g.members.is_empty() && g.selector.is_empty() {
            errs.push(Error::new(
                g.pos.clone(),
                path,
                "a group names its endpoints by members, by selector, or both",
            ));
        }
    }
}

/// A host the tool can be pointed at: no blank, no control character and
/// nothing that starts like an option, so it cannot become part of a
/// command or of the tool's own files.
fn host_ok(host: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || ".-_:[]%".contains(c);
    if host.is_empty() || host.starts_with('-') || !host.chars().all(allowed) {
        return Err(format!(
            "{host:?} cannot be an address: give a host name or an IP address, of letters, \
             digits and \". - _ : [ ] %\""
        ));
    }
    Ok(())
}

/// Each group's members, by group name, in the inventory's order.
fn members(inv: &Inventory) -> BTreeMap<String, Vec<String>> {
    inv.groups
        .iter()
        .map(|g| {
            let selector = (!g.selector.is_empty())
                .then(|| Selector::parse(&g.selector).ok())
                .flatten();
            let names = inv
                .endpoints
                .iter()
                .filter(|e| {
                    g.members.contains(&e.name)
                        || selector.as_ref().is_some_and(|s| s.matches(&e.labels))
                })
                .map(|e| e.name.clone())
                .collect();
            (g.name.clone(), names)
        })
        .collect()
}

/// `spec.endpoints.assign` as the key path under `data`: `data.` and one
/// or more names of letters, digits, `_` and `-`, joined by dots.
pub fn assign_path(text: &str) -> Result<Vec<String>, String> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let bad = || {
        format!(
            "{text:?}: assign names a data key, as data.configurations: data. and names of \
             letters, digits, _ and - joined by dots"
        )
    };
    let rest = text.strip_prefix("data.").ok_or_else(bad)?;
    let parts: Vec<String> = rest.split('.').map(str::to_owned).collect();
    if parts.iter().any(|p| {
        p.is_empty()
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    }) {
        return Err(bad());
    }
    Ok(parts)
}

fn select<'i>(
    inv: &'i Inventory,
    groups: &BTreeMap<String, Vec<String>>,
    selection: &EndpointSelection,
) -> Result<Vec<&'i InventoryEndpoint>, (String, String)> {
    let mut wanted = BTreeSet::new();
    for (i, n) in selection.names.iter().enumerate() {
        if !inv.endpoints.iter().any(|e| &e.name == n) {
            return Err((
                format!("spec.endpoints.names[{i}]"),
                format!(
                    "{n:?}: the inventory {:?} has no endpoint of that name",
                    inv.name
                ),
            ));
        }
        wanted.insert(n.as_str());
    }
    for (i, g) in selection.groups.iter().enumerate() {
        match groups.get(g) {
            Some(names) => wanted.extend(names.iter().map(String::as_str)),
            None => {
                return Err((
                    format!("spec.endpoints.groups[{i}]"),
                    format!(
                        "{g:?}: the inventory {:?} has no group of that name",
                        inv.name
                    ),
                ))
            }
        }
    }
    let every = selection.names.is_empty() && selection.groups.is_empty();
    let selector = if selection.selector.is_empty() {
        Selector::all()
    } else {
        Selector::parse(&selection.selector)
            .map_err(|why| ("spec.endpoints.selector".to_owned(), why))?
    };
    Ok(inv
        .endpoints
        .iter()
        .filter(|e| every || wanted.contains(e.name.as_str()))
        .filter(|e| selector.matches(&e.labels))
        .collect())
}

/// The document made for one endpoint.
fn instance(
    rs: &ResourceSet,
    e: &InventoryEndpoint,
    inv: &Inventory,
    groups: &BTreeMap<String, Vec<String>>,
) -> ResourceSet {
    let mut out = rs.clone();
    let address = if e.address.is_empty() {
        &e.name
    } else {
        &e.address
    };
    out.metadata.name = format!("{}{INSTANCE_SEPARATOR}{}", rs.metadata.name, e.name);
    // The document's own labels win over the endpoint's.
    let mut labels = e.labels.clone();
    labels.extend(rs.metadata.labels.clone());
    out.metadata.labels = labels;
    let pos = rs
        .spec
        .endpoints
        .as_ref()
        .map(|s| s.pos.clone())
        .unwrap_or_default();
    out.spec.target_host = Some(TargetHost {
        from: "inline".to_owned(),
        host: address.clone(),
        credential: e.credential.clone(),
        pos,
        ..TargetHost::default()
    });
    out.spec.endpoints = None;
    // Groups' vars in the order written, then the endpoint's own.
    let mut vars = Value::Map(BTreeMap::new());
    for g in &inv.groups {
        if groups.get(&g.name).is_some_and(|m| m.contains(&e.name)) {
            vars = deep(vars, &Value::Map(g.vars.clone()));
        }
    }
    vars = deep(vars, &Value::Map(e.vars.clone()));
    let in_groups: Vec<Value> = inv
        .groups
        .iter()
        .filter(|g| groups.get(&g.name).is_some_and(|m| m.contains(&e.name)))
        .map(|g| Value::String(g.name.clone()))
        .collect();
    let value = Value::Map(BTreeMap::from([
        ("name".to_owned(), Value::String(e.name.clone())),
        ("address".to_owned(), Value::String(address.clone())),
        (
            "labels".to_owned(),
            Value::Map(
                e.labels
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            ),
        ),
        ("vars".to_owned(), vars),
        ("groups".to_owned(), Value::List(in_groups)),
    ]));
    out.spec.instance = Some(Box::new(Instance {
        document: rs.metadata.name.clone(),
        endpoint: e.name.clone(),
        value,
        data: None,
        assign: rs
            .spec
            .endpoints
            .as_deref()
            .and_then(|s| assign_path(&s.assign).ok())
            .unwrap_or_default(),
    }));
    out
}

fn deep(base: Value, over: &Value) -> Value {
    match (base, over) {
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

/// The instance of `doc`, when it is one.
pub fn instance_of(doc: &Document) -> Option<&Instance> {
    match doc {
        Document::ResourceSet(d) => d.spec.instance.as_deref(),
        Document::Infrastructure(_) => None,
    }
}

/// Drops each instance whose document asks `spec.endpoints.assign` and
/// whose endpoint's data does not list the document there (decision
/// 0110). The list is of document names; a value there that is not a
/// list of text is an error.
pub fn assigned(bundle: &mut crate::Bundle, run: &crate::Data) -> Result<Vec<Document>, String> {
    let mut problems = Vec::new();
    let before = bundle.documents.len();
    let (kept, dropped): (Vec<Document>, Vec<Document>) = std::mem::take(&mut bundle.documents)
        .into_iter()
        .partition(|doc| {
            let Document::ResourceSet(rs) = doc else {
                return true;
            };
            let Some(inst) = rs.spec.instance.as_deref() else {
                return true;
            };
            if inst.assign.is_empty() {
                return true;
            }
            let data = inst.data.as_ref().unwrap_or(run);
            let shown = format!("data.{}", inst.assign.join("."));
            let path: Vec<&str> = inst.assign.iter().map(String::as_str).collect();
            match value_at(data, &path) {
                None | Some(Value::Null) => false,
                Some(Value::List(items)) => {
                    let mut names = Vec::new();
                    for item in items {
                        match item.as_str() {
                            Some(name) => names.push(name),
                            None => {
                                problems.push(format!(
                                    "{}: {shown} for the endpoint {} holds {}; it lists document \
                                 names",
                                    inst.document,
                                    inst.endpoint,
                                    item.describe()
                                ));
                                return false;
                            }
                        }
                    }
                    names.contains(&inst.document.as_str())
                }
                Some(other) => {
                    problems.push(format!(
                        "{}: {shown} for the endpoint {} is {}, not a list of document names",
                        inst.document,
                        inst.endpoint,
                        other.describe()
                    ));
                    false
                }
            }
        });
    bundle.documents = kept;
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    if before > 0 && bundle.documents.is_empty() {
        return Err(
            "no endpoint's data assigns any document of the run (spec.endpoints.assign)".to_owned(),
        );
    }
    Ok(dropped)
}

fn value_at<'v>(data: &'v crate::Data, path: &[&str]) -> Option<&'v Value> {
    let (first, rest) = path.split_first()?;
    let mut value = data.get(*first)?;
    for part in rest {
        value = value.as_map()?.get(*part)?;
    }
    Some(value)
}

/// The data `doc` is resolved with: an instance's own, or the run's, with
/// `endpoint.*` under Meridian's own key, where [`crate::resolve`] reads it.
pub fn data_for<'d>(doc: &Document, data: &'d crate::Data) -> std::borrow::Cow<'d, crate::Data> {
    let Some(inst) = instance_of(doc) else {
        return std::borrow::Cow::Borrowed(data);
    };
    let mut own = match &inst.data {
        // Meridian's own key is the run's: its id, the parameters given.
        Some(mine) => {
            let mut own = mine.clone();
            match data.get(crate::RESERVED_DATA_KEY) {
                Some(m) => own.insert(crate::RESERVED_DATA_KEY.to_owned(), m.clone()),
                None => own.remove(crate::RESERVED_DATA_KEY),
            };
            own
        }
        None => data.clone(),
    };
    let meridian = own
        .entry(crate::RESERVED_DATA_KEY.to_owned())
        .or_insert_with(|| Value::Map(BTreeMap::new()));
    if let Value::Map(m) = meridian {
        m.insert(ENDPOINT_KEY.to_owned(), inst.value.clone());
    }
    std::borrow::Cow::Owned(own)
}

/// The key under `meridian` in an instance's data that `endpoint.*` is
/// read from.
pub const ENDPOINT_KEY: &str = "endpoint";
