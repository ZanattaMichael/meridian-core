//! The merge of a hierarchy's layers, key by key under each path's rule
//! (decision 0096 and its part 2, decision 0097).

use std::collections::{BTreeMap, HashSet};

use meridian_ir::Value;

use crate::hierarchy::{Effective, Hierarchy, Strategy};
use crate::resolve::Data;

/// A value written in a layer that steps outside its key's rule for that
/// value. YAML writes it as a tag (`!replace`), JSON and YAML alike as a
/// mapping of one key (`$replace`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Directive {
    Replace,
    Unset,
    Append,
    Prepend,
}

/// The directive a value carries, and what it wraps.
fn directive(value: &Value) -> Option<(Directive, &Value)> {
    let map = value.as_map()?;
    if map.len() != 1 {
        return None;
    }
    let (key, inner) = map.iter().next()?;
    let directive = match key.as_str() {
        "$replace" => Directive::Replace,
        "$unset" => Directive::Unset,
        "$append" => Directive::Append,
        "$prepend" => Directive::Prepend,
        _ => return None,
    };
    Some((directive, inner))
}

/// The value at `path` in `data`, when every step is there.
fn lookup<'v>(data: &'v Data, path: &[String]) -> Option<&'v Value> {
    let (first, rest) = path.split_first()?;
    let mut value = data.get(first)?;
    for part in rest {
        value = value.as_map()?.get(part)?;
    }
    Some(value)
}

/// A path as an author writes it.
fn shown(path: &[String]) -> String {
    path.join(".")
}

/// What has been merged so far, and who set the keys a rule watches.
pub(crate) struct Merge<'a> {
    hierarchy: &'a Hierarchy,
    /// Each layer's name in messages, in order.
    names: &'a [String],
    /// Per path whose rule is `forbid` or `final`: the first layer to set it,
    /// and the value it set.
    set_by: BTreeMap<Vec<String>, (usize, Value)>,
}

impl<'a> Merge<'a> {
    pub(crate) fn new(hierarchy: &'a Hierarchy, names: &'a [String]) -> Self {
        Merge {
            hierarchy,
            names,
            set_by: BTreeMap::new(),
        }
    }

    /// Merges one layer, the next nearer, over what is merged so far.
    ///
    /// `forbid` and `final` are checked on the whole result, not as the
    /// merge reaches a path, so a layer cannot get past them by replacing,
    /// unsetting or nulling a key above the guarded one.
    pub(crate) fn layer(&mut self, out: &mut Data, layer: usize, data: Data) -> Result<(), String> {
        let mut written = Vec::new();
        self.forbidden_in(&data, &mut Vec::new(), &mut written);
        for path in &written {
            if let Some((first, _)) = self.set_by.get(path) {
                if *first != layer {
                    return Err(format!(
                        "{} is set by layer {} and by layer {}; its strategy is forbid, so one \
                         layer may set it",
                        shown(path),
                        self.names[*first],
                        self.names[layer]
                    ));
                }
            }
        }
        let mut path = Vec::new();
        self.map_into(out, data, &mut path, layer)?;
        for (path, (first, set)) in &self.set_by {
            if lookup(out, path) == Some(set) {
                continue;
            }
            let eff = self.hierarchy.effective(path);
            return Err(if eff.is_final {
                format!(
                    "{} is final: layer {} changes what layer {} set",
                    shown(path),
                    self.names[layer],
                    self.names[*first]
                )
            } else {
                format!(
                    "{} is set by layer {}; its strategy is forbid, so layer {} may not change it",
                    shown(path),
                    self.names[*first],
                    self.names[layer]
                )
            });
        }
        let mut guarded = Vec::new();
        self.guarded_in(out, &mut Vec::new(), &mut guarded);
        for (path, value) in guarded {
            self.set_by.entry(path).or_insert((layer, value));
        }
        Ok(())
    }

    /// The `forbid` paths a layer's own data writes, through any mapping or
    /// `$replace` above them.
    fn forbidden_in(&self, data: &Data, path: &mut Vec<String>, found: &mut Vec<Vec<String>>) {
        for (key, value) in data {
            path.push(key.clone());
            let value = match directive(value) {
                Some((Directive::Unset, _)) => None,
                Some((Directive::Replace, inner)) => Some(inner),
                Some(_) => Some(value),
                None => Some(value),
            };
            if let Some(value) = value {
                if self.hierarchy.effective(path).strategy == Strategy::Forbid {
                    found.push(path.clone());
                }
                if let Some(map) = value.as_map() {
                    self.forbidden_in(map, path, found);
                }
            }
            path.pop();
        }
    }

    /// Every path in the merged data whose rule is `forbid` or `final`, with
    /// its value.
    fn guarded_in(
        &self,
        data: &Data,
        path: &mut Vec<String>,
        found: &mut Vec<(Vec<String>, Value)>,
    ) {
        for (key, value) in data {
            path.push(key.clone());
            let eff = self.hierarchy.effective(path);
            if eff.is_final || eff.strategy == Strategy::Forbid {
                found.push((path.clone(), value.clone()));
            }
            if let Value::Map(map) = value {
                self.guarded_in(map, path, found);
            }
            path.pop();
        }
    }

    fn map_into(
        &mut self,
        base: &mut Data,
        over: Data,
        path: &mut Vec<String>,
        layer: usize,
    ) -> Result<(), String> {
        for (key, value) in over {
            path.push(key.clone());
            let eff = self.hierarchy.effective(path);
            if eff.nulls_remove && value == Value::Null {
                base.remove(&key);
            } else {
                if let Some(merged) = self.value(base.remove(&key), value, path, layer)? {
                    base.insert(key, merged);
                }
            }
            path.pop();
        }
        Ok(())
    }

    /// The value at `path` once `over`, from `layer`, is merged over `base`.
    /// `None` when the key is gone.
    fn value(
        &mut self,
        base: Option<Value>,
        over: Value,
        path: &mut Vec<String>,
        layer: usize,
    ) -> Result<Option<Value>, String> {
        let eff = self.hierarchy.effective(path);
        if let Some((d, inner)) = directive(&over) {
            let inner = inner.clone();
            return match d {
                Directive::Unset => Ok(None),
                Directive::Replace => Ok(strip(&inner)),
                Directive::Append | Directive::Prepend => {
                    let Value::List(items) = inner else {
                        return Err(format!(
                            "{}: ${} wraps a list, not {}",
                            shown(path),
                            if d == Directive::Append {
                                "append"
                            } else {
                                "prepend"
                            },
                            inner.describe()
                        ));
                    };
                    let items = items.iter().filter_map(strip).collect::<Vec<_>>();
                    let mut have = match base {
                        Some(Value::List(have)) => have,
                        _ => Vec::new(),
                    };
                    if d == Directive::Append {
                        have.extend(items);
                    } else {
                        let mut joined = items;
                        joined.extend(have);
                        have = joined;
                    }
                    Ok(Some(Value::List(finish_list(have, &eff, path)?)))
                }
            };
        }
        match eff.strategy {
            Strategy::FirstFound | Strategy::Forbid => Ok(strip(&over)),
            Strategy::UniqueArrayMerge => match over {
                Value::List(items) => self.list(base, items, &eff, path),
                other => Err(format!(
                    "key {:?}: unique-array-merge requires every layer to provide an array, got {}",
                    shown(path),
                    other.describe()
                )),
            },
            Strategy::DeepMerge | Strategy::Append | Strategy::Prepend | Strategy::MergeByKey => {
                match over {
                    Value::Map(over) => {
                        let mut merged = match base {
                            Some(Value::Map(base)) => base,
                            _ => Data::new(),
                        };
                        self.map_into(&mut merged, over, path, layer)?;
                        Ok(Some(Value::Map(merged)))
                    }
                    Value::List(items) if eff.strategy != Strategy::DeepMerge => {
                        self.list(base, items, &eff, path)
                    }
                    other => Ok(strip(&other)),
                }
            }
        }
    }

    /// A list from a nearer layer, merged with what a farther one gave.
    fn list(
        &mut self,
        base: Option<Value>,
        over: Vec<Value>,
        eff: &Effective,
        path: &mut [String],
    ) -> Result<Option<Value>, String> {
        let have = match base {
            Some(Value::List(have)) => have,
            _ => Vec::new(),
        };
        let over: Vec<Value> = over.iter().filter_map(strip).collect();
        let merged = match eff.strategy {
            Strategy::Prepend => {
                let mut joined = over;
                joined.extend(have);
                joined
            }
            Strategy::MergeByKey => {
                let mut joined = have;
                for item in over {
                    let id = field(&item, &eff.key, "mergeByKey", path)?;
                    let found = joined
                        .iter()
                        .map(|existing| field(existing, &eff.key, "mergeByKey", path))
                        .collect::<Result<Vec<_>, _>>()?
                        .iter()
                        .position(|existing| *existing == id);
                    match (found, item) {
                        (Some(at), Value::Map(item)) => {
                            let Value::Map(mut existing) = joined[at].clone() else {
                                unreachable!("a keyed item is a mapping")
                            };
                            merge_items(&mut existing, item);
                            joined[at] = Value::Map(existing);
                        }
                        (_, item) => joined.push(item),
                    }
                }
                joined
            }
            _ => {
                let mut joined = have;
                joined.extend(over);
                joined
            }
        };
        Ok(Some(Value::List(finish_list(merged, eff, path)?)))
    }
}

/// Two items `mergeByKey` matched: the nearer one's fields over the farther
/// one's, mappings key by key.
fn merge_items(base: &mut Data, over: Data) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(Value::Map(mine)), Value::Map(theirs)) => merge_items(mine, theirs),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// `unique` and `sortBy`, applied to a merged list.
fn finish_list(items: Vec<Value>, eff: &Effective, path: &[String]) -> Result<Vec<Value>, String> {
    let mut items = if eff.unique || eff.strategy == Strategy::UniqueArrayMerge {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for item in items {
            let id =
                identity(&item, &eff.key).map_err(|e| format!("key {:?}: {e}", shown(path)))?;
            if seen.insert(id) {
                out.push(item);
            }
        }
        out
    } else {
        items
    };
    if !eff.sort_by.is_empty() {
        let mut keyed = items
            .into_iter()
            .map(|item| Ok((field(&item, &eff.sort_by, "sortBy", path)?, item)))
            .collect::<Result<Vec<_>, String>>()?;
        keyed.sort_by(|(a, _), (b, _)| a.cmp(b));
        items = keyed.into_iter().map(|(_, item)| item).collect();
    }
    Ok(items)
}

/// The value of `name` in a list item that must be a mapping holding it, as
/// text to compare: numbers by value, so 2 sorts before 10.
fn field(item: &Value, name: &str, what: &str, path: &[String]) -> Result<FieldKey, String> {
    match item.as_map().and_then(|map| map.get(name)) {
        Some(Value::Int(n)) => Ok(FieldKey::Number(*n as f64)),
        Some(Value::Float(n)) => Ok(FieldKey::Number(*n)),
        Some(other) => Ok(FieldKey::Text(other.canonical())),
        None => Err(format!(
            "{}: {what} {name:?}: the item {} has no field {name:?}",
            shown(path),
            item.canonical()
        )),
    }
}

/// A field's value, ordered numbers first and by value, then text.
#[derive(Clone, Debug, PartialEq)]
enum FieldKey {
    Number(f64),
    Text(String),
}

impl FieldKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (FieldKey::Number(a), FieldKey::Number(b)) => {
                a.partial_cmp(b).unwrap_or(Ordering::Equal)
            }
            (FieldKey::Number(_), FieldKey::Text(_)) => Ordering::Less,
            (FieldKey::Text(_), FieldKey::Number(_)) => Ordering::Greater,
            (FieldKey::Text(a), FieldKey::Text(b)) => a.cmp(b),
        }
    }
}

/// A value with every directive inside it applied to nothing: `$unset`
/// leaves its key out, the others give what they wrap. `None` for a value
/// that is itself `$unset`.
pub(crate) fn strip(value: &Value) -> Option<Value> {
    if let Some((d, inner)) = directive(value) {
        return match d {
            Directive::Unset => None,
            _ => strip(inner),
        };
    }
    Some(match value {
        Value::Map(map) => Value::Map(
            map.iter()
                .filter_map(|(k, v)| strip(v).map(|v| (k.clone(), v)))
                .collect(),
        ),
        Value::List(items) => Value::List(items.iter().filter_map(strip).collect()),
        other => other.clone(),
    })
}

/// The string identity used to detect duplicates.
fn identity(item: &Value, dedup_key: &str) -> Result<String, String> {
    // A primitive in a list configured with a dedup key is identified by its
    // own value; mixing shapes is legal and should not error.
    let (false, Some(map)) = (dedup_key.is_empty(), item.as_map()) else {
        return Ok(item.canonical());
    };
    match map.get(dedup_key) {
        // Prefixed so a keyed identity can never collide with a whole-value one.
        Some(v) => Ok(format!("key:{}", v.canonical())),
        None => Err(format!(
            "unique-array-merge: element {} has no dedup key {dedup_key:?}",
            item.canonical()
        )),
    }
}
