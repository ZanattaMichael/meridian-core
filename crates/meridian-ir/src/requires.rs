//! `spec.requires`: what must be true of the run for a document to mean what
//! it says (plan 9.6). `validate` checks how it is written; a run checks it
//! is met before anything is resolved, and says everything unmet at once.
//!
//! Meridian runs no program a requirement names: a tool is looked for on
//! `PATH`, and an environment variable is tested for being set, never read
//! out.

use std::collections::BTreeMap;

use meridian_value::Value;

use crate::condition::Data;

/// The keys `spec.requires` takes.
pub const FIELDS: &[&str] = &[
    "meridian",
    "environment",
    "data",
    "plugins",
    "targets",
    "tools",
    "endpoints",
    "facts",
];

/// Keys of the plan that this build does not check yet, and why.
const LATER: &[(&str, &str)] = &[
    (
        "endpoints",
        "endpoint types and labels are checked with per-endpoint data (issue 448 part 6)",
    ),
    (
        "facts",
        "fact groups are gathered with per-endpoint data (issue 448 part 6)",
    ),
];

/// A document's requirements, read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Requires {
    /// A version range the `meridian` command must be in.
    pub meridian: String,
    /// Environment variables that must be set.
    pub environment: Vec<String>,
    /// Data keys, dotted, that must hold a value.
    pub data: Vec<String>,
    /// Target plugins that must be installed, by name.
    pub plugins: Vec<String>,
    /// Per target, a version range its tool must be in.
    pub targets: BTreeMap<String, String>,
    /// Programs that must be on `PATH`.
    pub tools: Vec<String>,
}

/// What a run has, for [`Requires::unmet`].
pub struct Run<'a> {
    /// The `meridian` command's version.
    pub meridian: &'a str,
    /// Whether an environment variable is set.
    pub env: &'a dyn Fn(&str) -> bool,
    /// The run's data.
    pub data: &'a Data,
    /// A target plugin's tool version: `None` when the plugin is not
    /// installed, empty when it cannot read one.
    pub target: &'a dyn Fn(&str) -> Option<String>,
    /// Whether a program is on `PATH`.
    pub on_path: &'a dyn Fn(&str) -> bool,
}

fn env_name_ok(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.split('.').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

/// A program's name: no path, so it can only be looked for on `PATH`.
fn program_ok(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

fn target_ok(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Whether `range` is a version range: `>=1.6 <2`, `=1.2.3`, `1.4`.
fn range_ok(range: &str) -> Result<(), String> {
    if range.trim().is_empty() {
        return Err("a version range cannot be empty".to_owned());
    }
    meridian_expr::version_satisfies("0.0.0", range).map(|_| ())
}

/// Reads `spec.requires` (at `at`), or says everything wrong with it.
pub fn read(fields: &BTreeMap<String, Value>, at: &str) -> Result<Requires, Vec<(String, String)>> {
    let mut problems = Vec::new();
    let mut out = Requires::default();
    for (key, value) in fields {
        let path = format!("{at}.{key}");
        let mut fail = |why: String| problems.push((path.clone(), why));
        if let Some((_, why)) = LATER.iter().find(|(k, _)| k == key) {
            fail(format!("{key:?} is not available yet: {why}"));
            continue;
        }
        let names = |fail: &mut dyn FnMut(String), what: &str| -> Vec<String> {
            let Value::List(items) = value else {
                fail(format!("must list {what}, not {}", value.describe()));
                return Vec::new();
            };
            items
                .iter()
                .filter_map(|item| match item {
                    Value::String(s) => Some(s.clone()),
                    other => {
                        fail(format!("each of {what} is text, not {}", other.describe()));
                        None
                    }
                })
                .collect()
        };
        match key.as_str() {
            "meridian" => match value {
                Value::String(range) => match range_ok(range) {
                    Ok(()) => out.meridian = range.clone(),
                    Err(why) => fail(why),
                },
                other => fail(format!("must be a version range, not {}", other.describe())),
            },
            "environment" => {
                for name in names(&mut fail, "environment variables") {
                    if env_name_ok(&name) {
                        out.environment.push(name);
                    } else {
                        fail(format!("{name:?} is not an environment variable's name"));
                    }
                }
            }
            "data" => {
                for name in names(&mut fail, "data keys") {
                    if key_ok(&name) {
                        out.data.push(name);
                    } else {
                        fail(format!(
                            "{name:?} is not a data key: parts of letters, digits, _ and -, \
                             joined by ."
                        ));
                    }
                }
            }
            "plugins" => {
                for name in names(&mut fail, "plugins") {
                    match name.strip_prefix("target/") {
                        Some(target) if target_ok(target) => out.plugins.push(target.to_owned()),
                        _ => fail(format!(
                            "{name:?} is not a plugin: write target/<name>, the only kind of \
                             plugin there is"
                        )),
                    }
                }
            }
            "targets" => {
                let Value::Map(targets) = value else {
                    fail(format!(
                        "must map each target to a version range, not {}",
                        value.describe()
                    ));
                    continue;
                };
                for (target, range) in targets {
                    let path = format!("{path}.{target}");
                    if !target_ok(target) {
                        problems.push((path, format!("{target:?} is not a target's name")));
                        continue;
                    }
                    match range {
                        Value::String(range) => match range_ok(range) {
                            Ok(()) => {
                                out.targets.insert(target.clone(), range.clone());
                            }
                            Err(why) => problems.push((path, why)),
                        },
                        other => problems.push((
                            path,
                            format!("must be a version range, not {}", other.describe()),
                        )),
                    }
                }
            }
            "tools" => {
                let Value::List(items) = value else {
                    fail(format!("must list programs, not {}", value.describe()));
                    continue;
                };
                for (i, item) in items.iter().enumerate() {
                    let path = format!("{path}[{i}]");
                    let name = match item {
                        Value::String(name) => name.clone(),
                        Value::Map(m) if m.contains_key("version") => {
                            problems.push((
                                format!("{path}.version"),
                                "a program's version is not checked: Meridian runs no program a \
                                 document names. For the tool a target drives, give its range \
                                 under targets"
                                    .to_owned(),
                            ));
                            continue;
                        }
                        Value::Map(m) => match (m.get("name"), m.len()) {
                            (Some(Value::String(name)), 1) => name.clone(),
                            _ => {
                                problems.push((
                                    path,
                                    "a program is its name, or {name: ...}".to_owned(),
                                ));
                                continue;
                            }
                        },
                        other => {
                            problems.push((
                                path,
                                format!("a program is its name, not {}", other.describe()),
                            ));
                            continue;
                        }
                    };
                    if program_ok(&name) {
                        out.tools.push(name);
                    } else {
                        problems.push((
                            path,
                            format!("{name:?} is not a program's name: it is looked for on PATH, so it has no path"),
                        ));
                    }
                }
            }
            _ => fail(format!(
                "unknown field {key:?} (spec.requires takes: {})",
                FIELDS.join(", ")
            )),
        }
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

/// Whether `data` holds a value at the dotted `key`.
fn holds(data: &Data, key: &str) -> bool {
    let mut parts = key.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let mut at = match data.get(first) {
        Some(value) => value,
        None => return false,
    };
    for part in parts {
        at = match at {
            Value::Map(m) => match m.get(part) {
                Some(value) => value,
                None => return false,
            },
            _ => return false,
        };
    }
    !matches!(at, Value::Null)
}

impl Requires {
    /// Whether nothing is required.
    pub fn is_empty(&self) -> bool {
        *self == Requires::default()
    }

    /// Everything required that the run does not have, each said in full.
    pub fn unmet(&self, run: &Run<'_>) -> Vec<String> {
        let mut out = Vec::new();
        if !self.meridian.is_empty()
            && !meridian_expr::version_satisfies(run.meridian, &self.meridian).unwrap_or(false)
        {
            out.push(format!(
                "meridian {} is required, and this is {}",
                self.meridian, run.meridian
            ));
        }
        for name in &self.environment {
            if !(run.env)(name) {
                out.push(format!("the environment variable {name} is not set"));
            }
        }
        for key in &self.data {
            if !holds(run.data, key) {
                out.push(format!(
                    "data.{key} has no value: give it with --data or --set, or in a layer"
                ));
            }
        }
        for name in &self.plugins {
            if (run.target)(name).is_none() {
                out.push(format!("the target plugin {name} is not installed"));
            }
        }
        for (name, range) in &self.targets {
            match (run.target)(name) {
                None => out.push(format!("the target plugin {name} is not installed")),
                Some(version) if version.is_empty() => out.push(format!(
                    "{name} {range} is required, and the {name} plugin cannot read its tool's \
                     version"
                )),
                Some(version) => {
                    if !meridian_expr::version_satisfies(&version, range).unwrap_or(false) {
                        out.push(format!("{name} {range} is required, and this is {version}"));
                    }
                }
            }
        }
        for name in &self.tools {
            if !(run.on_path)(name) {
                out.push(format!("the program {name} is not on PATH"));
            }
        }
        out
    }
}
