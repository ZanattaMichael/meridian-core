//! `spec.parameters`: typed values a document asks for, given by whoever
//! runs it (issue 448 part 4, decision 0099).
//!
//! A declaration is checked once, with no values, at `validate`
//! ([`problems`]). Values are worked out at resolve ([`values`]) from, the
//! later winning: the declaration's `default`; each `--param-file`; the
//! environment, `MERIDIAN_PARAM_<NAME>`; `--param name=value`. The command
//! line carries what it was given in the data, under Meridian's own key, so
//! a saved plan holds it too: [`FROM_TEXT`] for what was given as text, and
//! [`FROM_FILE`] for a file's values, which keep their YAML types.
//!
//! Every problem with every parameter is reported at once.

use std::collections::{BTreeMap, BTreeSet};

use meridian_expr::{has_interpolation, Expr, Names, Scope, Template};
use meridian_value::Value;

/// The key under `meridian` in the data of the values given as text, by
/// `--param` and the environment, each read as its declared type.
pub const FROM_TEXT: &str = "param";
/// The key under `meridian` in the data of a `--param-file`'s values.
pub const FROM_FILE: &str = "paramFile";
/// The key under `meridian` in the data of the `MERIDIAN_PARAM_<NAME>`
/// variables, each by `<NAME>`, read as text like `--param`.
pub const FROM_ENV: &str = "paramEnv";

/// The fields a declaration takes.
pub const FIELDS: &[&str] = &[
    "type",
    "description",
    "default",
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
    "validate",
    "sensitive",
    "deprecated",
    "final",
];

/// The fields that make sense only at the top of a parameter, not on an
/// item of a list or a property of a map.
const TOP_ONLY: &[&str] = &["validate", "sensitive", "deprecated", "final"];

/// The types a parameter can have.
pub const TYPES: &[&str] = &["string", "number", "integer", "bool", "list", "map", "any"];

/// The longest a parameter's name may be.
const MAX_NAME: usize = 64;

/// Whether `name` can name a parameter: letters, digits and `_`, starting
/// with a letter, so `MERIDIAN_PARAM_<NAME>` and `--param name=` both fit.
pub fn name_ok(name: &str) -> bool {
    name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The environment variable that gives a parameter.
pub fn env_name(name: &str) -> String {
    format!("MERIDIAN_PARAM_{}", name.to_ascii_uppercase())
}

/// One declaration, read.
#[derive(Clone, Debug)]
pub struct Param {
    pub ty: String,
    pub description: String,
    pub default: Option<Value>,
    pub choices: Vec<Value>,
    pub pattern: Option<regex::Regex>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub min_length: Option<usize>,
    pub max_length: Option<usize>,
    pub items: Option<Box<Param>>,
    pub properties: BTreeMap<String, Param>,
    pub required: Vec<String>,
    pub additional: bool,
    pub validate: Vec<(String, String)>,
    pub sensitive: bool,
    pub deprecated: String,
    pub fixed: bool,
}

/// Reads one declaration, or says everything wrong with it.
pub fn read(value: &Value, at: &str, top: bool) -> Result<Param, Vec<(String, String)>> {
    let mut problems = Vec::new();
    let mut fail = |path: String, why: String| problems.push((path, why));
    let Value::Map(fields) = value else {
        return Err(vec![(
            at.to_owned(),
            format!(
                "a parameter is a mapping of its settings ({}), not {}",
                "type, default, description and checks",
                value.describe()
            ),
        )]);
    };
    for key in fields.keys() {
        if !FIELDS.contains(&key.as_str()) {
            fail(
                format!("{at}.{key}"),
                format!(
                    "unknown field {key:?} (a parameter takes: {})",
                    FIELDS.join(", ")
                ),
            );
        } else if !top && TOP_ONLY.contains(&key.as_str()) {
            fail(
                format!("{at}.{key}"),
                format!("{key:?} is set on the parameter itself, not on an item or property"),
            );
        }
    }
    let text = |key: &str, fail: &mut dyn FnMut(String, String)| -> String {
        match fields.get(key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => {
                fail(
                    format!("{at}.{key}"),
                    format!("must be text, not {}", other.describe()),
                );
                String::new()
            }
        }
    };
    let ty = text("type", &mut fail);
    let ty = if ty.is_empty() {
        fail(
            format!("{at}.type"),
            format!("a parameter needs a type ({})", TYPES.join(", ")),
        );
        "any".to_owned()
    } else if !TYPES.contains(&ty.as_str()) {
        fail(
            format!("{at}.type"),
            format!("unknown type {ty:?} (types: {})", TYPES.join(", ")),
        );
        "any".to_owned()
    } else {
        ty
    };
    let description = text("description", &mut fail);
    let deprecated = text("deprecated", &mut fail);
    let flag = |key: &str, fail: &mut dyn FnMut(String, String)| -> bool {
        match fields.get(key) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(other) => {
                fail(
                    format!("{at}.{key}"),
                    format!("must be true or false, not {}", other.describe()),
                );
                false
            }
        }
    };
    let sensitive = flag("sensitive", &mut fail);
    let fixed = flag("final", &mut fail);
    let number = |key: &str, fail: &mut dyn FnMut(String, String)| -> Option<f64> {
        match fields.get(key)? {
            Value::Int(n) => Some(*n as f64),
            Value::Uint(n) => Some(*n as f64),
            Value::Float(n) => Some(*n),
            other => {
                fail(
                    format!("{at}.{key}"),
                    format!("must be a number, not {}", other.describe()),
                );
                None
            }
        }
    };
    let min = number("min", &mut fail);
    let max = number("max", &mut fail);
    if (min.is_some() || max.is_some()) && !matches!(ty.as_str(), "integer" | "number") {
        fail(
            format!("{at}.min"),
            format!("min and max are for an integer or a number, and the type is {ty}"),
        );
    }
    let length = |key: &str, fail: &mut dyn FnMut(String, String)| -> Option<usize> {
        match fields.get(key)? {
            Value::Int(n) if *n >= 0 => Some(*n as usize),
            Value::Uint(n) => Some(*n as usize),
            other => {
                fail(
                    format!("{at}.{key}"),
                    format!(
                        "must be a whole number of 0 or more, not {}",
                        other.describe()
                    ),
                );
                None
            }
        }
    };
    let min_length = length("minLength", &mut fail);
    let max_length = length("maxLength", &mut fail);
    if (min_length.is_some() || max_length.is_some())
        && !matches!(ty.as_str(), "string" | "list" | "map")
    {
        fail(
            format!("{at}.minLength"),
            format!(
                "minLength and maxLength are for a string, a list or a map, and the type is {ty}"
            ),
        );
    }
    let choices = match fields.get("enum") {
        None => Vec::new(),
        Some(Value::List(items)) if !items.is_empty() => items.clone(),
        Some(other) => {
            fail(
                format!("{at}.enum"),
                format!(
                    "must be a list of the values allowed, not {}",
                    other.describe()
                ),
            );
            Vec::new()
        }
    };
    let pattern_text = text("pattern", &mut fail);
    let pattern = if pattern_text.is_empty() {
        None
    } else if ty != "string" {
        fail(
            format!("{at}.pattern"),
            format!("a pattern is for a string, and the type is {ty}"),
        );
        None
    } else {
        match regex::Regex::new(&pattern_text) {
            Ok(re) => Some(re),
            Err(e) => {
                fail(format!("{at}.pattern"), format!("is not a pattern: {e}"));
                None
            }
        }
    };
    let items = match fields.get("items") {
        None => None,
        Some(_) if ty != "list" => {
            fail(
                format!("{at}.items"),
                format!("items is for a list, and the type is {ty}"),
            );
            None
        }
        Some(item) => match read(item, &format!("{at}.items"), false) {
            Ok(item) => Some(Box::new(item)),
            Err(found) => {
                problems.extend(found);
                None
            }
        },
    };
    let mut properties = BTreeMap::new();
    match fields.get("properties") {
        None => {}
        Some(_) if ty != "map" => problems.push((
            format!("{at}.properties"),
            format!("properties is for a map, and the type is {ty}"),
        )),
        Some(Value::Map(declared)) => {
            for (key, value) in declared {
                match read(value, &format!("{at}.properties.{key}"), false) {
                    Ok(p) => {
                        properties.insert(key.clone(), p);
                    }
                    Err(found) => problems.extend(found),
                }
            }
        }
        Some(other) => problems.push((
            format!("{at}.properties"),
            format!(
                "must map each key to its declaration, not {}",
                other.describe()
            ),
        )),
    }
    let mut required = Vec::new();
    match fields.get("required") {
        None => {}
        Some(Value::List(names)) => {
            for name in names {
                match name {
                    Value::String(s) if properties.contains_key(s) => required.push(s.clone()),
                    Value::String(s) => problems.push((
                        format!("{at}.required"),
                        format!("{s:?} is not one of the map's properties"),
                    )),
                    other => problems.push((
                        format!("{at}.required"),
                        format!("names a property by its key, not {}", other.describe()),
                    )),
                }
            }
        }
        Some(other) => problems.push((
            format!("{at}.required"),
            format!(
                "must list the keys that must be given, not {}",
                other.describe()
            ),
        )),
    }
    let additional = match fields.get("additionalProperties") {
        None => properties.is_empty(),
        Some(Value::Bool(b)) => *b,
        Some(other) => {
            problems.push((
                format!("{at}.additionalProperties"),
                format!("must be true or false, not {}", other.describe()),
            ));
            true
        }
    };
    let mut validate = Vec::new();
    match fields.get("validate") {
        None => {}
        Some(Value::List(rules)) => {
            for (i, rule) in rules.iter().enumerate() {
                let path = format!("{at}.validate[{i}]");
                let (Value::Map(rule), true) = (rule, true) else {
                    problems.push((path, "is a mapping of rule and message".to_owned()));
                    continue;
                };
                match (rule.get("rule"), rule.get("message")) {
                    (Some(Value::String(r)), Some(Value::String(m))) if rule.len() == 2 => {
                        validate.push((r.clone(), m.clone()))
                    }
                    _ => problems.push((
                        path,
                        "takes exactly a rule, a condition, and a message, both text".to_owned(),
                    )),
                }
            }
        }
        Some(other) => problems.push((
            format!("{at}.validate"),
            format!("must be a list of rules, not {}", other.describe()),
        )),
    }
    let default = fields.get("default").cloned();
    if sensitive && default.is_some() {
        problems.push((
            format!("{at}.default"),
            "a sensitive parameter has no default: a secret is never written in a document"
                .to_owned(),
        ));
    }
    if fixed && default.is_none() {
        problems.push((
            format!("{at}.final"),
            "final fixes the parameter to its default, and it has none".to_owned(),
        ));
    }
    let param = Param {
        ty,
        description,
        default,
        choices,
        pattern,
        min,
        max,
        min_length,
        max_length,
        items,
        properties,
        required,
        additional,
        validate,
        sensitive,
        deprecated,
        fixed,
    };
    // A plain default is checked now; one that is an expression when it is
    // worked out.
    if let Some(default) = &param.default {
        if !holds_interpolation(default) {
            for why in param.check(default, &format!("{at}.default")) {
                problems.push(why);
            }
        }
    }
    if problems.is_empty() {
        Ok(param)
    } else {
        Err(problems)
    }
}

fn holds_interpolation(value: &Value) -> bool {
    match value {
        Value::String(s) => has_interpolation(s),
        Value::List(items) => items.iter().any(holds_interpolation),
        Value::Map(map) => map.values().any(holds_interpolation),
        _ => false,
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => format!("{s:?}"),
        Value::Secret(_) => meridian_value::SENSITIVE.to_owned(),
        other => other.canonical(),
    }
}

fn length_of(value: &Value) -> Option<usize> {
    match value {
        Value::String(s) => Some(s.chars().count()),
        Value::List(items) => Some(items.len()),
        Value::Map(map) => Some(map.len()),
        _ => None,
    }
}

impl Param {
    /// Everything wrong with `value` for this declaration.
    pub fn check(&self, value: &Value, at: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut fail = |why: String| found.push((at.to_owned(), why));
        let fits = match (self.ty.as_str(), value) {
            ("any", _) => true,
            (_, Value::Secret(_)) => self.ty == "string",
            ("string", Value::String(_)) => true,
            ("integer", Value::Int(_) | Value::Uint(_)) => true,
            ("number", Value::Int(_) | Value::Uint(_) | Value::Float(_)) => true,
            ("bool", Value::Bool(_)) => true,
            ("list", Value::List(_)) => true,
            ("map", Value::Map(_)) => true,
            _ => false,
        };
        if !fits {
            fail(format!(
                "{} is {}, and must be of type {}",
                shown(value),
                value.describe(),
                self.ty
            ));
            return found;
        }
        if matches!(value, Value::Secret(_)) {
            return found;
        }
        if !self.choices.is_empty() && !self.choices.contains(value) {
            let allowed: Vec<String> = self.choices.iter().map(shown).collect();
            fail(format!(
                "{} is not one of the values allowed: {}",
                shown(value),
                allowed.join(", ")
            ));
        }
        if let (Some(re), Value::String(s)) = (&self.pattern, value) {
            if !re.is_match(s) {
                fail(format!(
                    "{s:?} does not match the pattern {:?}",
                    re.as_str()
                ));
            }
        }
        let n = match value {
            Value::Int(n) => Some(*n as f64),
            Value::Uint(n) => Some(*n as f64),
            Value::Float(n) => Some(*n),
            _ => None,
        };
        if let (Some(n), Some(min)) = (n, self.min) {
            if n < min {
                fail(format!("{} is less than the minimum, {min}", shown(value)));
            }
        }
        if let (Some(n), Some(max)) = (n, self.max) {
            if n > max {
                fail(format!("{} is more than the maximum, {max}", shown(value)));
            }
        }
        if let Some(len) = length_of(value) {
            if let Some(min) = self.min_length {
                if len < min {
                    fail(format!(
                        "has {len} {}, fewer than the minimum, {min}",
                        unit(value)
                    ));
                }
            }
            if let Some(max) = self.max_length {
                if len > max {
                    fail(format!(
                        "has {len} {}, more than the maximum, {max}",
                        unit(value)
                    ));
                }
            }
        }
        if let (Some(item), Value::List(items)) = (&self.items, value) {
            for (i, v) in items.iter().enumerate() {
                found.extend(item.check(v, &format!("{at}[{i}]")));
            }
        }
        if let Value::Map(map) = value {
            for key in &self.required {
                if !map.contains_key(key) && self.properties[key].default.is_none() {
                    found.push((at.to_owned(), format!("the key {key:?} is required")));
                }
            }
            for (key, v) in map {
                match self.properties.get(key) {
                    Some(p) => found.extend(p.check(v, &format!("{at}.{key}"))),
                    None if !self.additional => {
                        let known: Vec<&str> = self.properties.keys().map(String::as_str).collect();
                        found.push((
                            format!("{at}.{key}"),
                            format!("is not a key of this map (keys: {})", known.join(", ")),
                        ));
                    }
                    None => {}
                }
            }
        }
        found
    }

    /// The value with each property's default filled in where it is not
    /// given, however deep.
    pub fn filled(&self, value: Value) -> Value {
        match value {
            Value::Map(mut map) if !self.properties.is_empty() => {
                for (key, p) in &self.properties {
                    match map.remove(key) {
                        Some(v) => {
                            map.insert(key.clone(), p.filled(v));
                        }
                        None => {
                            if let Some(d) = &p.default {
                                map.insert(key.clone(), p.filled(d.clone()));
                            }
                        }
                    }
                }
                Value::Map(map)
            }
            Value::List(items) => match &self.items {
                Some(item) => Value::List(items.into_iter().map(|v| item.filled(v)).collect()),
                None => Value::List(items),
            },
            other => other,
        }
    }

    /// Reads text given on the command line or in the environment as this
    /// parameter's type.
    pub fn from_text(&self, text: &str) -> Result<Value, String> {
        let bad = |what: &str| format!("{text:?} is not {what}");
        match self.ty.as_str() {
            "string" => Ok(Value::String(text.to_owned())),
            "integer" => text
                .trim()
                .parse::<i64>()
                .map(Value::Int)
                .map_err(|_| bad("a whole number")),
            "number" => {
                let t = text.trim();
                t.parse::<i64>()
                    .map(Value::Int)
                    .or_else(|_| t.parse::<f64>().map(Value::Float))
                    .ok()
                    .filter(|v| !matches!(v, Value::Float(f) if !f.is_finite()))
                    .ok_or_else(|| bad("a number"))
            }
            "bool" => match text.trim() {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                _ => Err(bad("true or false")),
            },
            // A list, a map or anything: one YAML or JSON value.
            _ => match crate::parse_value("--param", text.as_bytes()) {
                Ok(value) => Ok(value),
                Err(_) if self.ty == "any" => Ok(Value::String(text.to_owned())),
                Err(e) => Err(format!("{text:?} is not a {}: {e}", self.ty)),
            },
        }
    }
}

fn unit(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "characters",
        Value::List(_) => "items",
        _ => "keys",
    }
}

/// Everything wrong with a document's declarations, found without values:
/// each declaration's fields, and each name.
pub fn problems(parameters: &BTreeMap<String, Value>) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for (name, value) in parameters {
        let at = format!("spec.parameters.{name}");
        if !name_ok(name) {
            found.push((
                at.clone(),
                format!(
                    "a parameter's name is letters, digits and _, starting with a letter, at \
                     most {MAX_NAME} long, so --param {name}=... and {} both work",
                    env_name(name)
                ),
            ));
        }
        if let Err(more) = read(value, &at, true) {
            found.extend(more);
        }
    }
    found
}

/// What the run was given for parameters, as the command line keeps it in
/// the data.
#[derive(Clone, Debug, Default)]
pub struct Given {
    /// `--param`, by name.
    pub text: BTreeMap<String, Value>,
    /// `MERIDIAN_PARAM_<NAME>`, by `<NAME>`.
    pub env: BTreeMap<String, Value>,
    /// Each `--param-file`, merged in order, by name.
    pub file: BTreeMap<String, Value>,
    /// The run's data under the document's name, `data.<document>.<name>`:
    /// looked up for a parameter nothing else gives, before its default
    /// (decision 0107).
    pub data: BTreeMap<String, Value>,
    /// The document's name, for messages about `data`.
    pub document: String,
    /// A composite instance's `with`, by name: typed, and the one source a
    /// sensitive parameter may be given by.
    pub with: BTreeMap<String, Value>,
    /// Whether `with` is the only source, as it is for a composite.
    pub only_with: bool,
}

/// Reads what the run was given for parameters from Meridian's own key in
/// the data.
pub fn given(meridian: Option<&Value>) -> Given {
    let part = |key: &str| match meridian {
        Some(Value::Map(m)) => match m.get(key) {
            Some(Value::Map(given)) => given.clone(),
            _ => BTreeMap::new(),
        },
        _ => BTreeMap::new(),
    };
    Given {
        text: part(FROM_TEXT),
        env: part(FROM_ENV),
        file: part(FROM_FILE),
        data: BTreeMap::new(),
        document: String::new(),
        with: BTreeMap::new(),
        only_with: false,
    }
}

/// What reads `param.<name>` in an expression.
fn reads_params(text: &str) -> BTreeSet<String> {
    let reads = match Template::parse(text) {
        Ok(t) => t.reads(),
        Err(_) => return BTreeSet::new(),
    };
    reads
        .into_iter()
        .filter(|(root, _)| root == "param")
        .filter_map(|(_, key)| key)
        .collect()
}

fn default_reads(value: &Value, into: &mut BTreeSet<String>) {
    match value {
        Value::String(s) if has_interpolation(s) => into.extend(reads_params(s)),
        Value::List(items) => items.iter().for_each(|v| default_reads(v, into)),
        Value::Map(map) => map.values().for_each(|v| default_reads(v, into)),
        _ => {}
    }
}

/// Works out a default: the value, the scope and where it is, giving the
/// value or `(path, why)`.
pub type Place<'a> = dyn Fn(&Value, &Scope, &str) -> Result<Value, (String, String)> + 'a;

/// Works out every parameter's value: what was given, nearest first, or its
/// default, which may read other parameters and data. `scope` is what a
/// default and a `validate` rule may read besides `param`. Gives the values,
/// or every problem at once as `(path, why)`.
pub fn values(
    parameters: &BTreeMap<String, Value>,
    meridian: Option<&Value>,
    scope: &Scope,
    place: &Place<'_>,
) -> Result<BTreeMap<String, Value>, Vec<(String, String)>> {
    values_given(parameters, given(meridian), scope, place)
}

/// [`values`], from what is given.
pub fn values_given(
    parameters: &BTreeMap<String, Value>,
    given: Given,
    scope: &Scope,
    place: &Place<'_>,
) -> Result<BTreeMap<String, Value>, Vec<(String, String)>> {
    let mut problems = Vec::new();
    let mut declared = BTreeMap::new();
    for (name, value) in parameters {
        match read(value, &format!("spec.parameters.{name}"), true) {
            Ok(p) => {
                declared.insert(name.clone(), p);
            }
            Err(found) => problems.extend(found),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let Given {
        text,
        env,
        file,
        data,
        document,
        with,
        only_with,
    } = given;
    let mut out: BTreeMap<String, Value> = BTreeMap::new();
    let mut waiting: Vec<(&String, &Param)> = Vec::new();
    for (name, p) in &declared {
        let at = format!("spec.parameters.{name}");
        let from_env = env.get(&name.to_ascii_uppercase());
        let from_text = text
            .get(name)
            .map(|v| (v, "given by --param"))
            .or_else(|| from_env.map(|v| (v, "given by the environment")));
        let from_file = file.get(name);
        let from_with = with.get(name);
        let from_data = data.get(name);
        let in_data = || format!("data.{document}.{name}");
        if p.fixed && from_data.is_some() {
            problems.push((
                at.clone(),
                format!(
                    "is final: it is always its default, and the data gives it as {}",
                    in_data()
                ),
            ));
            continue;
        }
        if p.sensitive && from_data.is_some() {
            problems.push((
                at.clone(),
                format!(
                    "is sensitive, and the data gives it as {}: data is written down, and a \
                     secret never is; give it from a secret",
                    in_data()
                ),
            ));
            continue;
        }
        if p.fixed && (from_text.is_some() || from_file.is_some() || from_with.is_some()) {
            problems.push((
                at.clone(),
                "is final: it is always its default, and cannot be given".to_owned(),
            ));
            continue;
        }
        if p.sensitive && (from_text.is_some() || from_file.is_some()) {
            problems.push((
                at.clone(),
                "is sensitive, and a secret is never given on the command line, in the \
                 environment or in a parameter file, where it would be written down or \
                 seen; give it from a secret"
                    .to_owned(),
            ));
            continue;
        }
        let given = match (from_text, from_file) {
            _ if from_with.is_some() => from_with.map(|v| (v.clone(), "given by with")),
            (Some((Value::String(t), by)), _) => match p.from_text(t) {
                Ok(v) => Some((v, by)),
                Err(why) => {
                    problems.push((at, format!("{why} ({by})")));
                    continue;
                }
            },
            (Some((other, by)), _) => Some((other.clone(), by)),
            (None, Some(v)) => Some((v.clone(), "given by a --param-file")),
            (None, None) => from_data.map(|v| (v.clone(), "given by the data")),
        };
        match given {
            Some((value, by)) => {
                let value = p.filled(value);
                let found = p.check(&value, &at);
                if found.is_empty() {
                    out.insert(name.clone(), value);
                } else {
                    problems.extend(found.into_iter().map(|(a, w)| (a, format!("{w} ({by})"))));
                }
            }
            None if p.default.is_none() && only_with => {
                problems.push((
                    at,
                    "required, and the instance's with does not give it".to_owned(),
                ));
            }
            None if p.default.is_none() => {
                let how = if p.sensitive {
                    "it is sensitive, and only a secret can give it".to_owned()
                } else {
                    if document.is_empty() {
                        format!("--param {name}=..., {}, or a --param-file", env_name(name))
                    } else {
                        format!(
                            "--param {name}=..., {}, a --param-file, or data.{document}.{name}",
                            env_name(name)
                        )
                    }
                };
                problems.push((at, format!("required, and nothing gives it ({how})")));
            }
            None => waiting.push((name, p)),
        }
    }
    // Defaults, each once what it reads is known. One that reads a
    // parameter with a problem is left out: that problem is the one to fix.
    while !waiting.is_empty() {
        let ready = waiting.iter().position(|(name, p)| {
            let mut reads = BTreeSet::new();
            default_reads(p.default.as_ref().unwrap(), &mut reads);
            reads.remove(*name);
            reads
                .iter()
                .all(|r| out.contains_key(r) || !declared.contains_key(r))
        });
        let Some(i) = ready else {
            let names: Vec<&str> = waiting.iter().map(|(n, _)| n.as_str()).collect();
            if problems.is_empty() {
                problems.push((
                    "spec.parameters".to_owned(),
                    format!(
                        "these defaults read each other in a circle, or read a parameter \
                         that has a problem, so none can be worked out: {}",
                        names.join(", ")
                    ),
                ));
            }
            break;
        };
        let (name, p) = waiting.remove(i);
        let at = format!("spec.parameters.{name}.default");
        let scope = scope.clone().with("param", Value::Map(out.clone()));
        match place(p.default.as_ref().unwrap(), &scope, &at) {
            Ok(value) => {
                let value = p.filled(value);
                let found = p.check(&value, &at);
                if found.is_empty() {
                    out.insert(name.clone(), value);
                } else {
                    problems.extend(found);
                }
            }
            Err(why) => problems.push(why),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    // The rules, over every parameter at once.
    let scope = scope.clone().with("param", Value::Map(out.clone()));
    for (name, p) in &declared {
        for (i, (rule, message)) in p.validate.iter().enumerate() {
            let at = format!("spec.parameters.{name}.validate[{i}]");
            match crate::resolve::condition(rule)
                .and_then(|e: Expr| e.truth(&scope).map_err(|e| e.to_string()))
            {
                Ok(true) => {}
                Ok(false) => problems.push((format!("spec.parameters.{name}"), message.clone())),
                Err(why) => problems.push((at, why)),
            }
        }
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

/// What an expression in a parameter's default or rule may read: the
/// parameters, data and `meridian.run.id`. No variable or condition, which
/// may themselves read parameters.
pub fn names() -> Names {
    Names::new()
        .allow("data")
        .allow("param")
        .allow(crate::RESERVED_DATA_KEY)
        .refuse(
            "var",
            "a parameter's default and rules are worked out before any variable; read param, \
             data or meridian.run.id",
        )
        .refuse(
            "cond",
            "a parameter's default and rules are worked out before any condition; write the \
             condition out",
        )
        .refuse(
            "secret",
            "a parameter's default is written in the document, and a secret never is",
        )
        .hint("a parameter's default and rules read param.<name>, data.<key> or meridian.run.id")
}
