//! `meridian describe`: what each document asks for and declares, without
//! resolving anything or reading a secret (plan section 9.7).

use meridian_ir::{params, Bundle, Document, Value};

use crate::Failure;

fn kind(doc: &Document) -> &'static str {
    match doc {
        Document::Infrastructure(_) => "Infrastructure",
        Document::ResourceSet(_) => "ResourceSet",
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => format!("{s:?}"),
        other => other.canonical(),
    }
}

/// One parameter on one line: its type, then what is true of it.
fn parameter(name: &str, value: &Value) -> String {
    let Ok(p) = params::read(value, name, true) else {
        return format!("{name}  (not a valid declaration: see meridian validate)");
    };
    let mut notes = Vec::new();
    match (&p.default, p.sensitive) {
        (_, true) => notes.push("sensitive".to_owned()),
        (None, false) => notes.push("required".to_owned()),
        (Some(d), false) => notes.push(format!("default {}", shown(d))),
    }
    if p.fixed {
        notes.push("final".to_owned());
    }
    if !p.choices.is_empty() {
        let v: Vec<String> = p.choices.iter().map(shown).collect();
        notes.push(format!("one of {}", v.join(", ")));
    }
    if let Some(re) = &p.pattern {
        notes.push(format!("matches {:?}", re.as_str()));
    }
    match (p.min, p.max) {
        (Some(a), Some(b)) => notes.push(format!("{a} to {b}")),
        (Some(a), None) => notes.push(format!("at least {a}")),
        (None, Some(b)) => notes.push(format!("at most {b}")),
        _ => {}
    }
    match (p.min_length, p.max_length) {
        (Some(a), Some(b)) => notes.push(format!("length {a} to {b}")),
        (Some(a), None) => notes.push(format!("length at least {a}")),
        (None, Some(b)) => notes.push(format!("length at most {b}")),
        _ => {}
    }
    if !p.validate.is_empty() {
        notes.push(format!(
            "{} rule{}",
            p.validate.len(),
            if p.validate.len() == 1 { "" } else { "s" }
        ));
    }
    if !p.deprecated.is_empty() {
        notes.push(format!("deprecated: {}", p.deprecated));
    }
    notes.push(format!("--param {name}=..., {}", params::env_name(name)));
    let mut line = format!("{name:<14} {:<8} {}", p.ty, notes.join("; "));
    if !p.description.is_empty() {
        line.push_str(&format!("\n        {}", p.description));
    }
    line
}

pub(crate) fn describe(bundle: &Bundle) -> Result<(), Failure> {
    for (i, doc) in bundle.documents.iter().enumerate() {
        if i > 0 {
            outln!("");
        }
        let target = if doc.target().is_empty() {
            String::new()
        } else {
            format!(", target {}", doc.target())
        };
        outln!("{} ({}{target})", doc.name(), kind(doc));
        if !doc.parameters().is_empty() {
            outln!("  parameters");
            for (name, value) in doc.parameters() {
                outln!("    {}", parameter(name, value));
            }
        }
        if !doc.functions().is_empty() {
            let shown: Vec<String> = meridian_ir::functions::arities(doc.functions())
                .keys()
                .map(|name| {
                    let args = match doc.functions().get(name) {
                        Some(Value::Map(f)) => match f.get("args") {
                            Some(Value::List(a)) => a
                                .iter()
                                .map(|v| match v {
                                    Value::String(s) => s.clone(),
                                    other => other.canonical(),
                                })
                                .collect::<Vec<_>>()
                                .join(", "),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    };
                    format!("{name}({args})")
                })
                .collect();
            outln!("  functions     {}", shown.join(", "));
        }
        let names = |keys: Vec<&String>| -> String {
            keys.into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !doc.variables().is_empty() {
            outln!(
                "  variables     {}",
                names(doc.variables().keys().collect())
            );
        }
        if !doc.conditions().is_empty() {
            outln!(
                "  conditions    {}",
                names(doc.conditions().keys().collect())
            );
        }
        if !doc.secrets().is_empty() {
            let shown: Vec<String> = doc
                .secrets()
                .iter()
                .map(|s| format!("{} ({})", s.name, s.from))
                .collect();
            outln!("  secrets       {}", shown.join(", "));
        }
        if !doc.credentials().is_empty() {
            let shown: Vec<String> = doc
                .credentials()
                .iter()
                .map(|c| format!("{} ({})", c.name, c.r#type))
                .collect();
            outln!("  credentials   {}", shown.join(", "));
        }
        if let Ok(requires) = meridian_ir::requires::read(doc.requires(), "spec.requires") {
            if !requires.is_empty() {
                outln!("  requires      {}", requirements(&requires));
            }
        }
    }
    Ok(())
}

/// A document's requirements on one line: `meridian >=0.6; data: env`.
fn requirements(requires: &meridian_ir::requires::Requires) -> String {
    let mut parts = Vec::new();
    if !requires.meridian.is_empty() {
        parts.push(format!("meridian {}", requires.meridian));
    }
    for (label, names) in [
        ("environment", &requires.environment),
        ("data", &requires.data),
        ("tools", &requires.tools),
    ] {
        if !names.is_empty() {
            parts.push(format!("{label}: {}", names.join(", ")));
        }
    }
    if !requires.plugins.is_empty() {
        let shown: Vec<String> = requires
            .plugins
            .iter()
            .map(|p| format!("target/{p}"))
            .collect();
        parts.push(format!("plugins: {}", shown.join(", ")));
    }
    if !requires.targets.is_empty() {
        let shown: Vec<String> = requires
            .targets
            .iter()
            .map(|(name, range)| format!("{name} {range}"))
            .collect();
        parts.push(format!("targets: {}", shown.join(", ")));
    }
    parts.join("; ")
}
