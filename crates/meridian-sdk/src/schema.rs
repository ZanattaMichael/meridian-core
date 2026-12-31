//! What a target tells an editor about its resource types.
//!
//! A target already refuses a param or a state it does not take, but only
//! once a document is compiled. A schema says the same thing ahead of time,
//! so an editor can offer a type's params while the author is still typing
//! and explain each one. It is advice: `emit` remains the only judge of
//! whether a document compiles, and a schema must never promise something
//! `emit` refuses.
//!
//! A target that takes its tool's own types, such as `aws_instance`, cannot
//! list every param of every provider. It marks such a type `open`, which
//! tells an editor to accept any param and offer only what is listed. A
//! plugin that can ask its tool for those types serves
//! [`SchemaSource`](crate::SchemaSource), and the host caches what the tool
//! says; those schemas carry a [`source`](ResourceSchema::source).
//!
//! A schema is also data: it is written to the cache as JSON, and read back
//! by an editor that never started the plugin.

use crate::rules;
use crate::types::{CompileError, Resource};
use std::collections::BTreeMap;

use meridian_value::Value;

/// The shape of one param's value.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum ParamKind {
    /// Not stated: any value.
    #[default]
    Any,
    String,
    Bool,
    Integer,
    Number,
    List,
    #[serde(rename = "mapping")]
    Map,
}

impl ParamKind {
    /// The name the kind travels under and is shown as.
    pub fn as_str(self) -> &'static str {
        match self {
            ParamKind::Any => "any",
            ParamKind::String => "string",
            ParamKind::Bool => "boolean",
            ParamKind::Integer => "integer",
            ParamKind::Number => "number",
            ParamKind::List => "list",
            ParamKind::Map => "mapping",
        }
    }

    /// The kind a name stands for. A name this build does not know is `Any`,
    /// so a newer plugin's kinds never make an older host refuse it.
    pub fn from_name(name: &str) -> ParamKind {
        match name {
            "string" => ParamKind::String,
            "boolean" => ParamKind::Bool,
            "integer" => ParamKind::Integer,
            "number" => ParamKind::Number,
            "list" => ParamKind::List,
            "mapping" => ParamKind::Map,
            _ => ParamKind::Any,
        }
    }
}

/// One param of a resource type.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ParamSchema {
    pub name: String,
    /// What the param means, for the person filling it in.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub kind: ParamKind,
    /// Whether the target refuses a resource that leaves it out.
    #[serde(skip_serializing_if = "is_false")]
    pub required: bool,
    /// The values it accepts, when they are a fixed set; empty otherwise.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// What a mapping holds, or each item of a list, when that is known:
    /// one entry per key. Empty means any content.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamSchema>,
    /// Whether a mapping accepts keys beyond the ones in `params`.
    #[serde(skip_serializing_if = "is_false")]
    pub open: bool,
    /// Whether the tool sets the value. A document never writes a computed
    /// param, but a reference such as `${id.name}` may read it.
    #[serde(skip_serializing_if = "is_false")]
    pub computed: bool,
    /// Whether the tool still takes the param but warns about it.
    #[serde(skip_serializing_if = "is_false")]
    pub deprecated: bool,
    /// Whether the tool treats the value as a secret.
    #[serde(skip_serializing_if = "is_false")]
    pub sensitive: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl ParamSchema {
    pub fn new(name: &str, kind: ParamKind, description: &str) -> Self {
        ParamSchema {
            name: name.to_owned(),
            description: description.to_owned(),
            kind,
            ..ParamSchema::default()
        }
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub fn values(mut self, values: &[&str]) -> Self {
        self.values = values.iter().map(|v| (*v).to_owned()).collect();
        self
    }

    /// Describes what a mapping, or each item of a list, holds.
    pub fn with_params(mut self, params: Vec<ParamSchema>) -> Self {
        self.params = params;
        self
    }

    /// Says the mapping accepts keys beyond the listed ones.
    pub fn open(mut self) -> Self {
        self.open = true;
        self
    }

    /// Says the tool sets the value and a document does not write it.
    pub fn computed(mut self) -> Self {
        self.computed = true;
        self
    }

    /// The nested param called `name`, if this one lists it.
    pub fn find_param(&self, name: &str) -> Option<&ParamSchema> {
        self.params.iter().find(|p| p.name == name)
    }
}

/// One resource type of a target.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ResourceSchema {
    /// The type as a document writes it. A name with `<` in it, such as
    /// `<provider>_<type>`, is a pattern and not a literal type.
    pub r#type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The states the type accepts. Empty means it takes no state.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<String>,
    /// The state assumed when a resource declares none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub default_state: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamSchema>,
    /// Whether params beyond the listed ones are accepted.
    #[serde(skip_serializing_if = "is_false")]
    pub open: bool,
    /// The notify actions the type can perform.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// Where the schema came from, when a tool described it: the provider,
    /// package or API server and its version. Empty for a schema the plugin
    /// itself declares.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
}

impl ResourceSchema {
    /// A type whose params are exactly the listed ones.
    pub fn closed(name: &str, description: &str) -> Self {
        ResourceSchema {
            r#type: name.to_owned(),
            description: description.to_owned(),
            ..ResourceSchema::default()
        }
    }

    /// A type that passes its params through to the tool, so any param may
    /// be valid.
    pub fn open(name: &str, description: &str) -> Self {
        ResourceSchema {
            open: true,
            ..ResourceSchema::closed(name, description)
        }
    }

    pub fn states(mut self, states: &[&str], default: &str) -> Self {
        self.states = states.iter().map(|s| (*s).to_owned()).collect();
        self.default_state = default.to_owned();
        self
    }

    pub fn actions(mut self, actions: &[&str]) -> Self {
        self.actions = actions.iter().map(|a| (*a).to_owned()).collect();
        self
    }

    pub fn param(mut self, param: ParamSchema) -> Self {
        self.params.push(param);
        self
    }

    pub fn with_params(mut self, params: Vec<ParamSchema>) -> Self {
        self.params = params;
        self
    }

    /// Whether the type name is a pattern, such as `<provider>_<type>`.
    pub fn is_pattern(&self) -> bool {
        self.r#type.contains('<')
    }

    /// The param called `name`, if the type lists one.
    pub fn find_param(&self, name: &str) -> Option<&ParamSchema> {
        self.params.iter().find(|p| p.name == name)
    }

    /// The param at a path inside `params`, such as `["tags", "Name"]`, and
    /// whether unlisted keys are accepted where the path ends. `None` when
    /// a step names something the schema does not list; the second value
    /// is then meaningless. An empty path is the type itself: `Some(None)`.
    pub fn at_path(&self, path: &[&str]) -> Option<Option<&ParamSchema>> {
        let mut current: Option<&ParamSchema> = None;
        for step in path {
            let next = match current {
                None => self.find_param(step),
                Some(p) => p.find_param(step),
            };
            current = Some(next?);
        }
        Some(current)
    }

    /// Says where the schema was read from.
    pub fn from_source(mut self, source: &str) -> Self {
        self.source = source.to_owned();
        self
    }
}

/// Reads a [JSON Schema](https://json-schema.org/) object into the params
/// of a resource type. Many tools publish their types in it: DSC v3
/// resource manifests, the CloudFormation registry, Pulumi packages, and
/// Kubernetes once its OpenAPI document is resolved.
///
/// `schema` is the JSON Schema as a [`Value`] (see
/// [`decode_value`](crate::decode_value)). `resolve` answers a `$ref` with
/// the schema it points to, or `None` to leave it as any value; a tool
/// whose documents are self-contained passes `|_| None`. What this reads:
/// `properties`, `required`, `type`, `enum`, `description`, `items`,
/// `additionalProperties`, `deprecated`, `readOnly` (as computed) and
/// `writeOnly` (as sensitive), plus `allOf`, `oneOf` and `anyOf` when every
/// branch describes an object (their properties are joined). Nesting stops
/// at [`MAX_SCHEMA_DEPTH`], so a recursive schema ends.
pub fn params_from_json_schema<'a>(
    schema: &'a Value,
    resolve: &dyn Fn(&str) -> Option<&'a Value>,
) -> (Vec<ParamSchema>, bool) {
    let mut seen = Vec::new();
    json_object(schema, resolve, 0, &mut seen)
}

/// How many mappings inside mappings a JSON Schema is read down to.
pub const MAX_SCHEMA_DEPTH: usize = 12;

fn json_text(v: &Value, key: &str) -> String {
    v.as_map()
        .and_then(|m| m.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn json_flag(v: &Value, key: &str) -> bool {
    matches!(v.as_map().and_then(|m| m.get(key)), Some(Value::Bool(true)))
}

/// Follows `$ref`s until a schema with content is found. A reference that
/// cannot be answered, or that loops, is treated as any value.
fn json_deref<'a>(
    schema: &'a Value,
    resolve: &dyn Fn(&str) -> Option<&'a Value>,
    seen: &mut Vec<String>,
) -> Option<&'a Value> {
    let mut current = schema;
    for _ in 0..MAX_SCHEMA_DEPTH {
        let Some(target) = current
            .as_map()
            .and_then(|m| m.get("$ref"))
            .and_then(Value::as_str)
        else {
            return Some(current);
        };
        if seen.iter().any(|s| s == target) {
            return None;
        }
        seen.push(target.to_owned());
        current = resolve(target)?;
    }
    None
}

/// The keys of an object schema, and whether it accepts other keys.
fn json_object<'a>(
    schema: &'a Value,
    resolve: &dyn Fn(&str) -> Option<&'a Value>,
    depth: usize,
    seen: &mut Vec<String>,
) -> (Vec<ParamSchema>, bool) {
    let mark = seen.len();
    let Some(schema) = json_deref(schema, resolve, seen) else {
        seen.truncate(mark);
        return (Vec::new(), true);
    };
    let Some(map) = schema.as_map() else {
        seen.truncate(mark);
        return (Vec::new(), true);
    };
    let mut params: Vec<ParamSchema> = Vec::new();
    let mut open = match map.get("additionalProperties") {
        // Keys taken by pattern (Compose's `x-` extensions) keep a mapping
        // open whatever it says about other keys.
        Some(Value::Bool(false)) => map.contains_key("patternProperties"),
        // A schema that lists no properties and says nothing about others
        // is a free mapping.
        _ => !map.contains_key("properties") || map.contains_key("patternProperties"),
    };
    let required: Vec<&str> = map
        .get("required")
        .and_then(Value::as_list)
        .map(|l| l.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let Some(props) = map.get("properties").and_then(Value::as_map) {
        for (name, prop) in props {
            let mut p = json_param(name, prop, resolve, depth + 1, seen);
            p.required = required.contains(&name.as_str());
            params.push(p);
        }
    }
    // A type made of several object schemas takes the keys of all of them.
    for combinator in ["allOf", "oneOf", "anyOf"] {
        let Some(branches) = map.get(combinator).and_then(Value::as_list) else {
            continue;
        };
        for branch in branches {
            if depth >= MAX_SCHEMA_DEPTH {
                break;
            }
            let (more, branch_open) = json_object(branch, resolve, depth + 1, seen);
            // An allOf part that takes keys by pattern (Compose's `x-`
            // extensions on what a service is made of) opens the whole.
            let by_pattern = json_deref(branch, resolve, seen)
                .and_then(Value::as_map)
                .is_some_and(|m| m.contains_key("patternProperties"));
            open |= branch_open && (combinator != "allOf" || by_pattern);
            for p in more {
                if !params.iter().any(|q| q.name == p.name) {
                    params.push(p);
                }
            }
        }
    }
    seen.truncate(mark);
    (params, open)
}

fn json_kind(map: &BTreeMap<String, Value>) -> ParamKind {
    let named = match map.get("type") {
        Some(Value::String(t)) => Some(t.as_str()),
        // `["string", "null"]`: the first kind that is not null.
        Some(Value::List(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null"),
        _ => None,
    };
    match named {
        Some("string") => ParamKind::String,
        Some("boolean") => ParamKind::Bool,
        Some("integer") => ParamKind::Integer,
        Some("number") => ParamKind::Number,
        Some("array") => ParamKind::List,
        Some("object") => ParamKind::Map,
        _ if map.contains_key("properties") => ParamKind::Map,
        _ if map.contains_key("items") => ParamKind::List,
        _ if map.contains_key("enum") => ParamKind::String,
        _ => ParamKind::Any,
    }
}

fn json_param<'a>(
    name: &str,
    schema: &'a Value,
    resolve: &dyn Fn(&str) -> Option<&'a Value>,
    depth: usize,
    seen: &mut Vec<String>,
) -> ParamSchema {
    let mark = seen.len();
    let mut p = ParamSchema::new(name, ParamKind::Any, "");
    let Some(schema) = json_deref(schema, resolve, seen) else {
        seen.truncate(mark);
        return p;
    };
    let Some(map) = schema.as_map() else {
        seen.truncate(mark);
        return p;
    };
    p.description = json_text(schema, "description");
    p.kind = json_kind(map);
    p.deprecated = json_flag(schema, "deprecated");
    p.computed = json_flag(schema, "readOnly");
    p.sensitive = json_flag(schema, "writeOnly");
    if let Some(values) = map.get("enum").and_then(Value::as_list) {
        p.values = values
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Int(i) => Some(i.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
            .collect();
    }
    if depth < MAX_SCHEMA_DEPTH {
        match p.kind {
            ParamKind::Map => {
                let (nested, open) = json_object(schema, resolve, depth, seen);
                p.params = nested;
                p.open = open;
            }
            ParamKind::List => {
                if let Some(items) = map.get("items") {
                    let (nested, open) = json_object(items, resolve, depth, seen);
                    p.params = nested;
                    p.open = open;
                }
            }
            _ => {}
        }
    }
    seen.truncate(mark);
    p
}

/// What each of the shared configuration management types is.
const SHARED_TYPES: &[(&str, &str)] = &[
    ("cron", "A scheduled command in a user's crontab."),
    (
        "exec",
        "A command to run. The escape hatch for what no other type covers.",
    ),
    (
        "file",
        "A file or directory, with its content, owner and mode.",
    ),
    ("group", "A local group."),
    (
        "mount",
        "A filesystem mount: its line in /etc/fstab, and whether it is mounted.",
    ),
    (
        "package",
        "A package installed through the system's package manager.",
    ),
    (
        "packageRepository",
        "A repository the system's package manager installs from: apt or yum.",
    ),
    (
        "service",
        "A system service: whether it runs, and whether it starts at boot.",
    ),
    ("user", "A local user account."),
];

/// The params of the shared configuration management types: type, param,
/// kind, description. One table, so every target that takes these types
/// describes a param in the same words.
const SHARED_PARAMS: &[(&str, &str, ParamKind, &str)] = &[
    ("cron", "command", ParamKind::String, "The command to run."),
    (
        "cron",
        "day",
        ParamKind::Any,
        "Day of the month, as cron writes it. Default `*`.",
    ),
    (
        "cron",
        "hour",
        ParamKind::Any,
        "Hour, as cron writes it. Default `*`.",
    ),
    (
        "cron",
        "minute",
        ParamKind::Any,
        "Minute, as cron writes it. Default `*`.",
    ),
    (
        "cron",
        "month",
        ParamKind::Any,
        "Month, as cron writes it. Default `*`.",
    ),
    (
        "cron",
        "name",
        ParamKind::String,
        "The job's name, which identifies it in the crontab.",
    ),
    (
        "cron",
        "user",
        ParamKind::String,
        "The user whose crontab holds the job. Default `root`.",
    ),
    (
        "cron",
        "weekday",
        ParamKind::Any,
        "Day of the week, as cron writes it (0 is Sunday). Default `*`.",
    ),
    (
        "exec",
        "chdir",
        ParamKind::String,
        "The directory to run the command in.",
    ),
    (
        "exec",
        "command",
        ParamKind::String,
        "The command line to run.",
    ),
    (
        "exec",
        "creates",
        ParamKind::String,
        "A path the command creates. The command is skipped when the path already exists.",
    ),
    (
        "exec",
        "removes",
        ParamKind::String,
        "A path the command removes. The command is skipped when the path does not exist.",
    ),
    (
        "exec",
        "shell",
        ParamKind::Bool,
        "Run the command through a shell, so pipes and redirection work.",
    ),
    (
        "file",
        "append",
        ParamKind::Bool,
        "Add the content to the end of the file instead of replacing it.",
    ),
    (
        "file",
        "checksum",
        ParamKind::String,
        "With `source`: the download's expected digest, written `sha256:<hex>`.",
    ),
    (
        "file",
        "content",
        ParamKind::String,
        "The file's whole content.",
    ),
    (
        "file",
        "encoding",
        ParamKind::String,
        "How the content is encoded, such as `b64` or `gzip`.",
    ),
    (
        "file",
        "group",
        ParamKind::String,
        "The group that owns the file.",
    ),
    (
        "file",
        "mode",
        ParamKind::String,
        "The permissions, written as a quoted string such as \"0644\" so it is not read \
         as a number.",
    ),
    (
        "file",
        "owner",
        ParamKind::String,
        "The user that owns the file.",
    ),
    (
        "file",
        "path",
        ParamKind::String,
        "Where the file or directory is.",
    ),
    (
        "file",
        "source",
        ParamKind::String,
        "An `https://` or `http://` URL the file is downloaded from; requires `checksum`.",
    ),
    (
        "file",
        "target",
        ParamKind::String,
        "With state `link`: the path the link points to.",
    ),
    (
        "group",
        "gid",
        ParamKind::Integer,
        "The group's numeric id.",
    ),
    (
        "group",
        "members",
        ParamKind::List,
        "The users that belong to the group.",
    ),
    ("group", "name", ParamKind::String, "The group's name."),
    (
        "group",
        "system",
        ParamKind::Bool,
        "Create a system group, with an id from the system range.",
    ),
    ("package", "name", ParamKind::String, "The package's name."),
    (
        "mount",
        "device",
        ParamKind::String,
        "What is mounted: a device such as /dev/sdb1, UUID=..., or server:/export.",
    ),
    (
        "mount",
        "force",
        ParamKind::Bool,
        "With `state: absent`: also remove the mount point, when it is an empty directory. A \
         non-empty one is left and the resource fails.",
    ),
    (
        "mount",
        "fstype",
        ParamKind::String,
        "The filesystem type, such as ext4, xfs or nfs.",
    ),
    (
        "mount",
        "options",
        ParamKind::String,
        "Mount options, comma-separated. Default `defaults`.",
    ),
    ("mount", "path", ParamKind::String, "The mount point."),
    (
        "package",
        "version",
        ParamKind::String,
        "The version to install.",
    ),
    (
        "packageRepository",
        "components",
        ParamKind::List,
        "With `format: apt`: the archive's components. Default `[main]`.",
    ),
    (
        "packageRepository",
        "distribution",
        ParamKind::String,
        "With `format: apt`: the suite, such as `bookworm` or `stable`. Required for apt.",
    ),
    (
        "packageRepository",
        "format",
        ParamKind::String,
        "`apt` or `yum` (yum also serves dnf).",
    ),
    (
        "packageRepository",
        "key",
        ParamKind::String,
        "The URL of the key the repository is signed with.",
    ),
    (
        "packageRepository",
        "name",
        ParamKind::String,
        "The repository's name: its file name and id.",
    ),
    (
        "packageRepository",
        "url",
        ParamKind::String,
        "The repository's base URL.",
    ),
    (
        "service",
        "enabled",
        ParamKind::Bool,
        "Whether the service starts when the machine boots.",
    ),
    ("service", "name", ParamKind::String, "The service's name."),
    (
        "user",
        "gecos",
        ParamKind::String,
        "The account's full name or comment.",
    ),
    (
        "user",
        "groups",
        ParamKind::List,
        "The groups the user belongs to, beyond its primary group.",
    ),
    (
        "user",
        "home",
        ParamKind::String,
        "The user's home directory.",
    ),
    (
        "user",
        "lock_passwd",
        ParamKind::Bool,
        "Disable password login for the account.",
    ),
    ("user", "name", ParamKind::String, "The user's login name."),
    (
        "user",
        "primary_group",
        ParamKind::String,
        "The user's primary group.",
    ),
    (
        "user",
        "shell",
        ParamKind::String,
        "The user's login shell.",
    ),
    (
        "user",
        "ssh_authorized_keys",
        ParamKind::List,
        "The public keys allowed to log in as the user.",
    ),
    (
        "user",
        "sudo",
        ParamKind::Any,
        "The user's sudo rule, such as `ALL=(ALL) NOPASSWD:ALL`.",
    ),
    (
        "user",
        "system",
        ParamKind::Bool,
        "Create a system account, with an id from the system range.",
    ),
    ("user", "uid", ParamKind::Integer, "The user's numeric id."),
];

/// The names of the shared configuration management types, sorted.
pub fn shared_type_names() -> Vec<&'static str> {
    SHARED_TYPES.iter().map(|(name, _)| *name).collect()
}

/// Native types that do what one shared type does, by the name each tool
/// gives them, with that shared type. A document that uses one can move
/// between configuration management targets by writing the shared type.
/// Not every native type has one: `ansible.builtin.lineinfile` does not.
const SHARED_EQUIVALENTS: &[(&str, &str)] = &[
    // Ansible.
    ("ansible.builtin.apt", "package"),
    ("ansible.builtin.apt_repository", "packageRepository"),
    ("ansible.builtin.command", "exec"),
    ("ansible.builtin.copy", "file"),
    ("ansible.builtin.cron", "cron"),
    ("ansible.builtin.deb822_repository", "packageRepository"),
    ("ansible.builtin.dnf", "package"),
    ("ansible.builtin.file", "file"),
    ("ansible.builtin.group", "group"),
    ("ansible.builtin.package", "package"),
    ("ansible.builtin.service", "service"),
    ("ansible.builtin.shell", "exec"),
    ("ansible.builtin.systemd", "service"),
    ("ansible.builtin.systemd_service", "service"),
    ("ansible.builtin.template", "file"),
    ("ansible.builtin.user", "user"),
    ("ansible.builtin.yum", "package"),
    ("ansible.builtin.yum_repository", "packageRepository"),
    ("ansible.posix.mount", "mount"),
    // Chef.
    ("apt_package", "package"),
    ("apt_repository", "packageRepository"),
    ("bash", "exec"),
    ("cookbook_file", "file"),
    ("dnf_package", "package"),
    ("remote_file", "file"),
    ("systemd_unit", "service"),
    ("template", "file"),
    ("yum_package", "package"),
    ("yum_repository", "packageRepository"),
    // Salt.
    ("cmd.run", "exec"),
    ("cron.present", "cron"),
    ("file.managed", "file"),
    ("group.present", "group"),
    ("mount.mounted", "mount"),
    ("pkg.installed", "package"),
    ("pkgrepo.managed", "packageRepository"),
    ("service.running", "service"),
    ("user.present", "user"),
    // Puppet and OpenVox.
    ("yumrepo", "packageRepository"),
];

/// The shared type that does what the native type `name` does, when there is
/// one: for `native/<name>` that is `<name>` itself, otherwise the entry for
/// the tool's own name.
pub fn shared_equivalent(name: &str) -> Option<&'static str> {
    match TypeName::read(name) {
        TypeName::Shared(_) => None,
        TypeName::NativeNamedLikeShared(bare) => {
            SHARED_TYPES.iter().map(|(t, _)| *t).find(|t| *t == bare)
        }
        TypeName::Native(native) => SHARED_EQUIVALENTS
            .iter()
            .find(|(n, _)| *n == native)
            .map(|(_, shared)| *shared),
    }
}

/// Whether `name` is one of the shared configuration management types.
pub fn is_shared_type(name: &str) -> bool {
    SHARED_TYPES.iter().any(|(t, _)| *t == name)
}

/// What a configuration management target writes before a native type name
/// that would otherwise be read as a shared type: `native/file` is the
/// tool's own `file`, where `file` is the shared one.
pub const NATIVE_PREFIX: &str = "native/";

/// How a `type` on a configuration management target is read: one of the
/// six shared types, the tool's own type, or the tool's own type under a
/// name a shared type has taken.
///
/// A dotted or namespaced native name (`ansible.builtin.lineinfile`,
/// `pkgrepo.managed`, `mysql::db`) never collides with a shared type, so it
/// is written as the tool writes it. A bare native name that is also a
/// shared type (Puppet's `file`, Chef's `package`) is reached as
/// `native/<name>`; the bare word stays the shared type on every target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeName<'a> {
    /// One of the shared types, which every configuration management target
    /// maps itself.
    Shared(&'a str),
    /// The tool's own type, named as the tool names it.
    Native(&'a str),
    /// The tool's own type whose bare name is a shared type, written
    /// `native/<name>`; the value is the bare name.
    NativeNamedLikeShared(&'a str),
}

impl<'a> TypeName<'a> {
    /// Reads a resource's `type`.
    pub fn read(name: &'a str) -> Self {
        if is_shared_type(name) {
            return TypeName::Shared(name);
        }
        match name.strip_prefix(NATIVE_PREFIX) {
            Some(bare) => TypeName::NativeNamedLikeShared(bare),
            None => TypeName::Native(name),
        }
    }

    /// The name the tool knows the type by: the bare name under a
    /// `native/` prefix, otherwise the name as written.
    pub fn tool_name(self) -> &'a str {
        match self {
            TypeName::Shared(name) | TypeName::Native(name) => name,
            TypeName::NativeNamedLikeShared(bare) => bare,
        }
    }

    /// Whether the type is the tool's own and not a shared one.
    pub fn is_native(self) -> bool {
        !matches!(self, TypeName::Shared(_))
    }
}

/// Checks a resource of one of the shared configuration management types
/// against [`SHARED_PARAMS`]: every param the table knows must hold a value
/// of the table's kind. A resource of any other type, and a param the table
/// does not list, pass untouched; whether a target accepts the param at all
/// is the target's own rule.
///
/// Every target that takes the shared types calls this first in its
/// transform stage, so the same document is accepted or refused the same way
/// whichever tool it is moved to. The refusal is the standard one: rule
/// `invalid-param`, with the plugin filling in its own target name.
///
/// The reading is the strict one: text where a name is wanted, true or
/// false where a flag is wanted, a list where several are wanted. A secret
/// stands for text the tool resolves, so it passes wherever text would.
pub fn check_shared(resource: &Resource) -> Result<(), CompileError> {
    let r#type = resource.r#type.as_str();
    if !SHARED_TYPES.iter().any(|(t, _)| *t == r#type) {
        return Ok(());
    }
    if r#type == "file" {
        check_link(resource)?;
        check_source(resource)?;
    }
    for (name, value) in &resource.params {
        let Some((_, _, kind, _)) = SHARED_PARAMS
            .iter()
            .find(|(t, p, _, _)| *t == r#type && p == name)
        else {
            continue;
        };
        // A value with nothing in it, and a secret inside a list or a map,
        // are each refused by the target under a rule that names the real
        // problem (`empty-param`, `unsupported-secret-place`), so the kind
        // check stands aside for them.
        if matches!(value, Value::Null) || holds_secret(value) {
            continue;
        }
        let fits = match kind {
            ParamKind::Any => true,
            ParamKind::String => matches!(value, Value::String(_) | Value::Secret(_)),
            ParamKind::Bool => matches!(value, Value::Bool(_)),
            ParamKind::Integer => matches!(value, Value::Int(_) | Value::Uint(_)),
            ParamKind::Number => matches!(value, Value::Int(_) | Value::Uint(_) | Value::Float(_)),
            ParamKind::List => matches!(value, Value::List(_)),
            ParamKind::Map => matches!(value, Value::Map(_)),
        };
        if fits {
            continue;
        }
        let wanted = match kind {
            ParamKind::String => "text",
            ParamKind::Bool => "true or false",
            ParamKind::Integer => "a whole number",
            ParamKind::Number => "a number",
            ParamKind::List => "a list",
            ParamKind::Map => "a mapping",
            ParamKind::Any => "anything",
        };
        let mut msg = format!(
            "param {name:?} of a {type} must be {wanted}, not {}",
            value.describe()
        );
        match (r#type, name.as_str(), value) {
            ("file", "mode", Value::Int(_) | Value::Uint(_)) => {
                msg.push_str(&format!(
                    "; write it quoted, so it is not read as a number: \"{}\"",
                    value.canonical()
                ));
            }
            (_, _, Value::List(items)) if *kind == ParamKind::String => {
                msg.push_str(&format!(
                    "; declare one resource per item ({} here)",
                    items.len()
                ));
            }
            (_, _, Value::String(_)) if *kind == ParamKind::List => {
                msg.push_str("; write it as a list: [value]");
            }
            (_, _, Value::String(_)) if *kind == ParamKind::Bool => {
                msg.push_str("; write true or false without quotes");
            }
            _ => {}
        }
        return Err(CompileError::for_resource(
            resource,
            &rules::INVALID_PARAM,
            msg,
        ));
    }
    Ok(())
}

/// The params a `packageRepository` takes, in the order an editor lists them.
pub const REPOSITORY_PARAMS: &[&str] =
    &["components", "distribution", "format", "key", "name", "url"];

/// The states a `packageRepository` takes, and the one assumed.
pub const REPOSITORY_STATES: &[&str] = &["absent", "present"];

/// A `packageRepository` read once, so every target refuses the same
/// documents the same way and maps only what is left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    /// The file name and id.
    pub name: String,
    /// The base URL.
    pub url: String,
    /// The signing key's URL.
    pub key: Option<String>,
    /// Whether the repository is wanted (`present`) or removed (`absent`).
    pub present: bool,
    /// What kind of repository it is.
    pub format: RepositoryFormat,
}

/// The two repository formats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepositoryFormat {
    /// A Debian archive.
    Apt {
        /// The suite.
        distribution: String,
        /// The components.
        components: Vec<String>,
    },
    /// A yum or dnf repository.
    Yum,
}

impl Repository {
    /// The one-line apt source: `deb <url> <distribution> <components>`.
    /// `None` for a yum repository.
    pub fn apt_line(&self) -> Option<String> {
        match &self.format {
            RepositoryFormat::Apt {
                distribution,
                components,
            } => Some(format!(
                "deb {} {} {}",
                self.url,
                distribution,
                components.join(" ")
            )),
            RepositoryFormat::Yum => None,
        }
    }
}

/// The params a `cron` job takes.
pub const CRON_PARAMS: &[&str] = &[
    "command", "day", "hour", "minute", "month", "name", "user", "weekday",
];

/// A `cron` job read once, so every target refuses the same documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CronJob {
    pub name: String,
    pub command: String,
    pub user: String,
    pub minute: String,
    pub hour: String,
    pub day: String,
    pub month: String,
    pub weekday: String,
    /// `present` or `absent`.
    pub present: bool,
}

/// What a `cron` job takes, for a target's editor schemas.
pub fn cron_schema() -> ResourceSchema {
    shared(
        "cron",
        CRON_PARAMS,
        &["command", "name"],
        REPOSITORY_STATES,
        "present",
        &[],
    )
}

/// Puts [`cron_schema`] first among the shared types in a target's list.
pub fn insert_cron_schema(schemas: &mut Vec<ResourceSchema>) {
    let at = schemas
        .iter()
        .position(|s| s.r#type.as_str() > "cron" && !s.r#type.contains('<'))
        .unwrap_or(schemas.len());
    schemas.insert(at, cron_schema());
}

/// Reads a `cron` job: kinds, required params, each schedule field one word.
pub fn cron_job(resource: &Resource) -> Result<CronJob, CompileError> {
    check_shared(resource)?;
    let fail = |rule: &rules::Rule, msg: String| CompileError::for_resource(resource, rule, msg);
    for name in resource.params.keys() {
        if !CRON_PARAMS.contains(&name.as_str()) {
            return Err(fail(
                &rules::UNSUPPORTED_PARAM,
                format!(
                    "resource type \"cron\" does not accept param {name:?} (accepted: {})",
                    CRON_PARAMS.join(", ")
                ),
            ));
        }
    }
    let text = |name: &str, default: Option<&str>| -> Result<String, CompileError> {
        match resource.params.get(name) {
            None => default.map(str::to_owned).ok_or_else(|| {
                fail(
                    &rules::MISSING_PARAM,
                    format!("resource type \"cron\" requires param {name:?}"),
                )
            }),
            Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
            Some(Value::Int(i)) => Ok(i.to_string()),
            Some(Value::Uint(u)) => Ok(u.to_string()),
            Some(Value::Secret(_)) => Err(fail(
                &rules::UNSUPPORTED_SECRET_PLACE,
                format!("param {name:?} of a cron job is written into the crontab, where a secret would be in the open"),
            )),
            Some(_) => Err(fail(
                &rules::EMPTY_PARAM,
                format!("param {name:?} on resource type \"cron\" has no value"),
            )),
        }
    };
    let field = |name: &str| -> Result<String, CompileError> {
        let value = text(name, Some("*"))?;
        if value.contains(char::is_whitespace) {
            return Err(fail(
                &rules::INVALID_PARAM,
                format!("param {name:?} is one cron field, such as */5 or 1-5, not {value:?}"),
            ));
        }
        Ok(value)
    };
    let name = text("name", None)?;
    if name.contains('\n') {
        return Err(fail(
            &rules::INVALID_PARAM,
            "a cron job's name is one line".to_owned(),
        ));
    }
    let command = text("command", None)?;
    if command.contains('\n') {
        return Err(fail(
            &rules::INVALID_PARAM,
            "a cron command is one line".to_owned(),
        ));
    }
    let present = match resource.state.as_str() {
        "" | "present" => true,
        "absent" => false,
        other => {
            return Err(fail(
                &rules::UNSUPPORTED_STATE,
                format!("a cron job takes state present or absent, not {other:?}"),
            ))
        }
    };
    Ok(CronJob {
        name,
        command,
        user: text("user", Some("root"))?,
        minute: field("minute")?,
        hour: field("hour")?,
        day: field("day")?,
        month: field("month")?,
        weekday: field("weekday")?,
        present,
    })
}

/// The params a `mount` takes.
pub const MOUNT_PARAMS: &[&str] = &["device", "force", "fstype", "options", "path"];
/// The states a `mount` takes; `mounted` is the default.
pub const MOUNT_STATES: &[&str] = &["absent", "mounted", "unmounted"];

/// A `mount` read once, so every target refuses the same documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub path: String,
    /// Empty for `absent` when not given.
    pub device: String,
    /// Empty for `absent` when not given.
    pub fstype: String,
    pub options: String,
    /// `mounted`, `unmounted` or `absent`.
    pub state: &'static str,
    /// With `absent`: also remove the mount point, when it is an empty
    /// directory. Never carried by an inverse (decision 0062).
    pub force: bool,
}

/// What a `mount` takes, for a target's editor schemas.
/// `states` is what the target takes: [`MOUNT_STATES`], or fewer.
pub fn mount_schema(states: &[&str]) -> ResourceSchema {
    shared("mount", MOUNT_PARAMS, &["path"], states, "mounted", &[])
}

/// Puts [`mount_schema`] in its place among the shared types in a target's list.
pub fn insert_mount_schema(schemas: &mut Vec<ResourceSchema>, states: &[&str]) {
    let at = schemas
        .iter()
        .position(|s| s.r#type.as_str() > "mount" && !s.r#type.contains('<'))
        .unwrap_or(schemas.len());
    schemas.insert(at, mount_schema(states));
}

/// Reads a `mount`: required params, one word each, an absolute mount point.
/// `device` and `fstype` are required unless the state is `absent`.
pub fn mount(resource: &Resource) -> Result<Mount, CompileError> {
    check_shared(resource)?;
    let fail = |rule: &rules::Rule, msg: String| CompileError::for_resource(resource, rule, msg);
    for name in resource.params.keys() {
        if !MOUNT_PARAMS.contains(&name.as_str()) {
            return Err(fail(
                &rules::UNSUPPORTED_PARAM,
                format!(
                    "resource type \"mount\" does not accept param {name:?} (accepted: {})",
                    MOUNT_PARAMS.join(", ")
                ),
            ));
        }
    }
    let word = |name: &str, default: Option<&str>| -> Result<String, CompileError> {
        let value = match resource.params.get(name) {
            None => default.map(str::to_owned).ok_or_else(|| {
                fail(
                    &rules::MISSING_PARAM,
                    format!("resource type \"mount\" requires param {name:?}"),
                )
            })?,
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Secret(_)) => {
                return Err(fail(
                    &rules::UNSUPPORTED_SECRET_PLACE,
                    format!("param {name:?} of a mount is written into /etc/fstab, where a secret would be in the open"),
                ))
            }
            Some(_) => {
                return Err(fail(
                    &rules::EMPTY_PARAM,
                    format!("param {name:?} on resource type \"mount\" has no value"),
                ))
            }
        };
        if value.contains(char::is_whitespace) {
            return Err(fail(
                &rules::INVALID_PARAM,
                format!("param {name:?} is one /etc/fstab field, with no spaces, not {value:?}"),
            ));
        }
        Ok(value)
    };
    let path = word("path", None)?;
    if !path.starts_with('/') {
        return Err(fail(
            &rules::INVALID_PARAM,
            format!("param \"path\" of a mount is an absolute path, not {path:?}"),
        ));
    }
    let state = match resource.state.as_str() {
        "" | "mounted" => "mounted",
        "unmounted" => "unmounted",
        "absent" => "absent",
        other => {
            return Err(fail(
                &rules::UNSUPPORTED_STATE,
                format!(
                    "resource type \"mount\" does not accept state {other:?} (accepted: {})",
                    MOUNT_STATES.join(", ")
                ),
            ))
        }
    };
    // A mount is removed by its path; what it held matters only to keep it.
    let kept = if state == "absent" { Some("") } else { None };
    // `force` says the mount point may go too. It is a property of the only
    // state that removes anything, so any other state carrying it is a
    // contradiction between a param and the state (0026, 0034). The kind
    // check in `check_shared` has already refused a value that is not a bool.
    let force = matches!(resource.params.get("force"), Some(Value::Bool(true)));
    if force && state != "absent" {
        return Err(fail(
            &rules::PARAM_CONFLICTS_WITH_STATE,
            format!(
                "param \"force\" removes the mount point, and state \"{state}\" keeps it: use \
                 state \"absent\" with force, or drop the param"
            ),
        ));
    }
    Ok(Mount {
        path,
        device: word("device", kept)?,
        fstype: word("fstype", kept)?,
        options: word("options", Some("defaults"))?,
        state,
        force,
    })
}

/// What a `packageRepository` takes, for a target's editor schemas.
pub fn repository_schema() -> ResourceSchema {
    shared(
        "packageRepository",
        REPOSITORY_PARAMS,
        &["format", "name", "url"],
        REPOSITORY_STATES,
        "present",
        &[],
    )
}

/// Puts [`repository_schema`] into a target's list, after `package`.
pub fn insert_repository_schema(schemas: &mut Vec<ResourceSchema>) {
    let at = schemas
        .iter()
        .position(|s| s.r#type == "package")
        .map_or(schemas.len(), |i| i + 1);
    schemas.insert(at, repository_schema());
}

/// Reads a `packageRepository`: checks every param's kind, what each format
/// takes, and the state. The caller fills in its own target name.
pub fn package_repository(resource: &Resource) -> Result<Repository, CompileError> {
    check_shared(resource)?;
    let refuse =
        |rule: &rules::Rule, msg: String| Err(CompileError::for_resource(resource, rule, msg));
    for name in resource.params.keys() {
        if !REPOSITORY_PARAMS.contains(&name.as_str()) {
            return refuse(
                &rules::UNSUPPORTED_PARAM,
                format!(
                    "resource type \"packageRepository\" does not accept param {name:?} (accepted: {})",
                    REPOSITORY_PARAMS.join(", ")
                ),
            );
        }
    }
    let text = |name: &str| -> Result<Option<String>, CompileError> {
        match resource.params.get(name) {
            None => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
            Some(Value::Secret(_)) => Err(CompileError::for_resource(
                resource,
                &rules::INVALID_PARAM,
                format!("param {name:?} of a packageRepository is not secret; write it as text"),
            )),
            Some(_) => Err(CompileError::for_resource(
                resource,
                &rules::EMPTY_PARAM,
                format!("param {name:?} on resource type \"packageRepository\" has no value"),
            )),
        }
    };
    let required = |name: &str| -> Result<String, CompileError> {
        text(name)?.ok_or_else(|| {
            CompileError::for_resource(
                resource,
                &rules::MISSING_PARAM,
                format!("resource type \"packageRepository\" requires param {name:?}"),
            )
        })
    };
    let name = required("name")?;
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return refuse(
            &rules::INVALID_PARAM,
            format!("the name {name:?} becomes a file name: use letters, digits, `-`, `_` and `.`"),
        );
    }
    let format = required("format")?;
    let url = required("url")?;
    let key = text("key")?;
    let present = match resource.state.as_str() {
        "" | "present" => true,
        "absent" => false,
        other => {
            return refuse(
                &rules::UNSUPPORTED_STATE,
                format!("a packageRepository takes state present or absent, not {other:?}"),
            )
        }
    };
    let format = match format.as_str() {
        "apt" => {
            let distribution = required("distribution")?;
            let components =
                match resource.params.get("components") {
                    None => vec!["main".to_owned()],
                    Some(Value::List(items)) if !items.is_empty() => {
                        let mut out = Vec::new();
                        for item in items {
                            match item {
                                Value::String(s)
                                    if !s.is_empty() && !s.contains(char::is_whitespace) =>
                                {
                                    out.push(s.clone())
                                }
                                other => {
                                    return refuse(
                                        &rules::INVALID_PARAM,
                                        format!(
                                            "each of \"components\" is one word, not {}",
                                            other.describe()
                                        ),
                                    )
                                }
                            }
                        }
                        out
                    }
                    Some(_) => return refuse(
                        &rules::EMPTY_PARAM,
                        "param \"components\" on resource type \"packageRepository\" has no value"
                            .to_owned(),
                    ),
                };
            RepositoryFormat::Apt {
                distribution,
                components,
            }
        }
        "yum" => {
            for apt_only in ["components", "distribution"] {
                if resource.params.contains_key(apt_only) {
                    return refuse(
                        &rules::UNSUPPORTED_PARAM,
                        format!("param {apt_only:?} is for an apt repository, not a yum one"),
                    );
                }
            }
            RepositoryFormat::Yum
        }
        other => {
            return refuse(
                &rules::INVALID_PARAM,
                format!("format {other:?} is not one Meridian maps; write apt or yum"),
            )
        }
    };
    Ok(Repository {
        name,
        url,
        key,
        present,
        format,
    })
}

/// A `file` in state `link` needs a `target` and takes no `content` or
/// `mode`; `target` means nothing in any other state.
fn check_link(resource: &Resource) -> Result<(), CompileError> {
    let conflict = |msg: &str| {
        Err(CompileError::for_resource(
            resource,
            &rules::PARAM_CONFLICTS_WITH_STATE,
            msg.to_owned(),
        ))
    };
    let has = |p: &str| resource.params.contains_key(p);
    if resource.state == "link" {
        if !has("target") {
            return Err(CompileError::for_resource(
                resource,
                &rules::MISSING_PARAM,
                "a file in state \"link\" requires param \"target\": the path it points to"
                    .to_owned(),
            ));
        }
        for param in ["append", "content", "encoding", "mode"] {
            if has(param) {
                return conflict(&format!(
                    "param {param:?} cannot be used with state \"link\": a link has no \
                     content or mode of its own; remove the param or the state"
                ));
            }
        }
    } else if has("target") {
        return conflict(
            "param \"target\" is for state \"link\"; add state: link or remove the param",
        );
    }
    Ok(())
}

/// A `file` downloaded from `source` needs a `sha256:` `checksum`, takes no
/// `content`, and is a plain file; `checksum` means nothing without `source`.
fn check_source(resource: &Resource) -> Result<(), CompileError> {
    let text = |p: &str| match resource.params.get(p) {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    };
    let has = |p: &str| resource.params.contains_key(p);
    let refuse = |rule: &'static rules::Rule, msg: String| {
        Err(CompileError::for_resource(resource, rule, msg))
    };
    if !has("source") {
        if has("checksum") {
            return refuse(
                &rules::PARAM_CONFLICTS_WITH_STATE,
                "param \"checksum\" is for a file downloaded from \"source\"; add source or \
                 remove the param"
                    .to_owned(),
            );
        }
        return Ok(());
    }
    if !matches!(resource.state.as_str(), "" | "present" | "file") {
        return refuse(
            &rules::PARAM_CONFLICTS_WITH_STATE,
            format!(
                "param \"source\" cannot be used with state {:?}: a download is a plain \
                 file; remove the param or the state",
                resource.state
            ),
        );
    }
    for param in ["append", "content", "encoding"] {
        if has(param) {
            return refuse(
                &rules::PARAM_CONFLICTS_WITH_STATE,
                format!(
                    "param {param:?} cannot be used with \"source\": the download is the \
                     content; remove one of them"
                ),
            );
        }
    }
    if let Some(url) = text("source") {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return refuse(
                &rules::INVALID_PARAM,
                format!("param \"source\" must be an https:// or http:// URL, not {url:?}"),
            );
        }
    }
    let Some(sum) = resource.params.get("checksum") else {
        return refuse(
            &rules::MISSING_PARAM,
            "a file with \"source\" requires param \"checksum\": sha256:<hex> of the \
             download"
                .to_owned(),
        );
    };
    if let Value::String(sum) = sum {
        if file_checksum_hex(sum).is_none() {
            return refuse(
                &rules::INVALID_PARAM,
                format!("param \"checksum\" must be sha256: and 64 hex digits, not {sum:?}"),
            );
        }
    }
    Ok(())
}

/// The hex digest of a `file`'s `checksum`, lowercased, when it is
/// `sha256:` and 64 hex digits.
pub fn file_checksum_hex(checksum: &str) -> Option<String> {
    let hex = checksum.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_lowercase())
}

/// Whether a secret sits somewhere inside a list or a map.
fn holds_secret(value: &Value) -> bool {
    match value {
        Value::List(items) => items
            .iter()
            .any(|v| matches!(v, Value::Secret(_)) || holds_secret(v)),
        Value::Map(map) => map
            .values()
            .any(|v| matches!(v, Value::Secret(_)) || holds_secret(v)),
        _ => false,
    }
}

/// Describes one of the shared configuration management types (`package`,
/// `service`, `file`, `user`, `group`, `exec`) as one target takes it.
///
/// The target passes what it accepts, straight from the table its transform
/// stage checks a resource against; the descriptions and value kinds come
/// from here. A param this module has no words for is still listed, with no
/// description, so a target can never accept something an editor hides.
pub fn shared(
    name: &str,
    params: &[&str],
    required: &[&str],
    states: &[&str],
    default_state: &str,
    actions: &[&str],
) -> ResourceSchema {
    let description = SHARED_TYPES
        .iter()
        .find(|(t, _)| *t == name)
        .map(|(_, d)| *d)
        .unwrap_or_default();
    let mut schema = ResourceSchema::closed(name, description)
        .states(states, default_state)
        .actions(actions);
    let mut names: Vec<&str> = params.to_vec();
    names.sort_unstable();
    names.dedup();
    for param in names {
        let (kind, description) = SHARED_PARAMS
            .iter()
            .find(|(t, p, _, _)| *t == name && *p == param)
            .map(|(_, _, kind, d)| (*kind, *d))
            .unwrap_or((ParamKind::Any, ""));
        let mut param_schema = ParamSchema::new(param, kind, description);
        param_schema.required = required.contains(&param);
        schema.params.push(param_schema);
    }
    schema.states.sort();
    schema.states.dedup();
    schema.actions.sort();
    schema.actions.dedup();
    schema
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shared_equivalent_is_a_shared_type_of_a_native_name() {
        for (native, shared) in SHARED_EQUIVALENTS {
            assert!(is_shared_type(shared), "{native} -> {shared}");
            assert!(!is_shared_type(native), "{native} is itself shared");
        }
        assert_eq!(shared_equivalent("native/file"), Some("file"));
        assert_eq!(shared_equivalent("pkg.installed"), Some("package"));
        assert_eq!(shared_equivalent("ansible.builtin.lineinfile"), None);
        assert_eq!(shared_equivalent("package"), None);
    }

    fn resource(r#type: &str, params: &[(&str, Value)]) -> Resource {
        Resource {
            id: "a".to_owned(),
            r#type: r#type.to_owned(),
            params: params
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
            ..Resource::default()
        }
    }

    #[test]
    fn a_mount_is_removed_by_its_path_alone() {
        let text = |s: &str| Value::String(s.to_owned());
        let mut r = resource("mount", &[("path", text("/srv/data"))]);
        assert_eq!(mount(&r).unwrap_err().rule, "missing-param");
        r.state = "absent".to_owned();
        let m = mount(&r).unwrap();
        assert_eq!((m.state, m.device.as_str()), ("absent", ""));
        assert!(!m.force, "a mount is not forced unless it says so");
    }

    #[test]
    fn a_mount_force_is_a_bool_its_absent_state_alone_takes() {
        let text = |s: &str| Value::String(s.to_owned());
        // `force` writes the removal of a directory, so it belongs to the one
        // state that removes anything.
        for state in ["mounted", "unmounted", ""] {
            let mut r = resource(
                "mount",
                &[
                    ("path", text("/srv/data")),
                    ("device", text("/dev/sdb1")),
                    ("fstype", text("ext4")),
                    ("force", Value::Bool(true)),
                ],
            );
            r.state = state.to_owned();
            let e = mount(&r).unwrap_err();
            assert_eq!(e.rule, "param-conflicts-with-state", "state {state:?}");
            assert!(e.msg.contains("\"force\""), "{}", e.msg);
            assert!(e.msg.contains("absent"), "{}", e.msg);
        }
        let mut r = resource(
            "mount",
            &[("path", text("/srv/data")), ("force", Value::Bool(true))],
        );
        r.state = "absent".to_owned();
        assert!(mount(&r).unwrap().force);
        // `force: false` reads exactly as no `force` at all.
        let plain = {
            let mut plain = resource("mount", &[("path", text("/srv/data"))]);
            plain.state = "absent".to_owned();
            mount(&plain).unwrap()
        };
        r.params.insert("force".to_owned(), Value::Bool(false));
        assert_eq!(mount(&r).unwrap(), plain);
        // The kind is checked in one place for every shared type.
        let mut wrong = resource("mount", &[("path", text("/srv/data"))]);
        wrong.state = "absent".to_owned();
        wrong
            .params
            .insert("force".to_owned(), Value::String("yes".to_owned()));
        assert_eq!(check_shared(&wrong).unwrap_err().rule, "invalid-param");
    }

    #[test]
    fn a_mount_force_is_advertised_where_its_state_is() {
        let schema = mount_schema(MOUNT_STATES);
        assert!(
            schema.params.iter().any(|p| p.name == "force"),
            "{schema:?}"
        );
        assert!(MOUNT_PARAMS.contains(&"force"));
    }

    #[test]
    fn a_download_needs_a_sha256_checksum_and_nothing_that_contradicts_it() {
        let text = |s: &str| Value::String(s.to_owned());
        let sum = format!("sha256:{}", "A".repeat(64));
        let rule = |state: &str, params: &[(&str, Value)]| {
            let mut r = resource("file", params);
            r.state = state.to_owned();
            check_shared(&r).err().map(|e| e.rule)
        };
        let url = ("source", text("https://example.com/tool"));
        assert_eq!(rule("", &[url.clone(), ("checksum", text(&sum))]), None);
        assert_eq!(file_checksum_hex(&sum), Some("a".repeat(64)));
        for (state, params, want) in [
            ("", vec![url.clone()], "missing-param"),
            (
                "",
                vec![("checksum", text(&sum))],
                "param-conflicts-with-state",
            ),
            (
                "directory",
                vec![url.clone(), ("checksum", text(&sum))],
                "param-conflicts-with-state",
            ),
            (
                "",
                vec![
                    url.clone(),
                    ("checksum", text(&sum)),
                    ("content", text("x")),
                ],
                "param-conflicts-with-state",
            ),
            (
                "",
                vec![("source", text("ftp://x")), ("checksum", text(&sum))],
                "invalid-param",
            ),
            (
                "",
                vec![url.clone(), ("checksum", text("md5:00"))],
                "invalid-param",
            ),
        ] {
            assert_eq!(
                rule(state, &params).as_deref(),
                Some(want),
                "{state} {params:?}"
            );
        }
    }

    #[test]
    fn shared_params_are_held_to_their_kind() {
        let text = |s: &str| Value::String(s.to_owned());
        for (r#type, params) in [
            ("package", vec![("name", text("nginx"))]),
            (
                "service",
                vec![("name", text("nginx")), ("enabled", Value::Bool(true))],
            ),
            (
                "file",
                vec![("path", text("/etc/x")), ("mode", text("0644"))],
            ),
            (
                "user",
                vec![
                    ("name", text("deploy")),
                    ("uid", Value::Int(1500)),
                    ("groups", Value::List(vec![text("adm")])),
                ],
            ),
            ("user", vec![("sudo", Value::List(Vec::new()))]),
            ("group", vec![("gid", Value::Uint(7))]),
            // A secret stands for text.
            (
                "file",
                vec![("content", Value::Secret(meridian_value::SecretRef::new(1)))],
            ),
            // Nothing at all, and a secret inside a list: the target's own
            // rules name those.
            ("package", vec![("name", Value::Null)]),
            (
                "file",
                vec![(
                    "content",
                    Value::List(vec![Value::Secret(meridian_value::SecretRef::new(1))]),
                )],
            ),
            // A type and a param the table does not know are not this check's.
            ("firewall", vec![("name", Value::Int(1))]),
            ("package", vec![("provider", Value::Int(1))]),
        ] {
            assert!(
                check_shared(&resource(r#type, &params)).is_ok(),
                "{type} {params:?}"
            );
        }
        let refused = |r#type: &str, params: &[(&str, Value)]| {
            let e = check_shared(&resource(r#type, params)).expect_err("refused");
            assert_eq!(e.rule, "invalid-param");
            assert_eq!(e.resource, "a");
            e.msg
        };
        assert_eq!(
            refused("package", &[("name", Value::Int(42))]),
            "param \"name\" of a package must be text, not a number"
        );
        assert_eq!(
            refused("package", &[("name", Value::List(vec![text("a"), text("b")]))]),
            "param \"name\" of a package must be text, not a list; declare one resource per item (2 here)"
        );
        assert_eq!(
            refused("service", &[("enabled", text("yes"))]),
            "param \"enabled\" of a service must be true or false, not a string; write true or false without quotes"
        );
        assert_eq!(
            refused("file", &[("mode", Value::Int(420))]),
            "param \"mode\" of a file must be text, not a number; write it quoted, so it is not read as a number: \"420\""
        );
        assert_eq!(
            refused("user", &[("groups", text("adm"))]),
            "param \"groups\" of a user must be a list, not a string; write it as a list: [value]"
        );
        assert_eq!(
            refused("user", &[("uid", text("1500"))]),
            "param \"uid\" of a user must be a whole number, not a string"
        );
    }

    #[test]
    fn a_shared_type_is_described_from_the_one_table() {
        let schema = shared(
            "service",
            &["name", "enabled"],
            &["name"],
            &["stopped", "running"],
            "running",
            &["restart"],
        );
        assert!(!schema.open);
        assert_eq!(schema.states, ["running", "stopped"]);
        let names: Vec<&str> = schema.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["enabled", "name"]);
        let name = schema.find_param("name").unwrap();
        assert!(name.required && !name.description.is_empty());
        assert_eq!(schema.find_param("enabled").unwrap().kind, ParamKind::Bool);
    }

    #[test]
    fn a_param_without_words_is_still_listed() {
        let schema = shared("package", &["name", "flavour"], &[], &[], "", &[]);
        let odd = schema.find_param("flavour").unwrap();
        assert_eq!(odd.kind, ParamKind::Any);
        assert!(odd.description.is_empty());
    }

    #[test]
    fn a_json_schema_becomes_params() {
        let text = br##"{
            "type": "object",
            "required": ["name"],
            "additionalProperties": false,
            "properties": {
                "name": {"type": "string", "description": "The name."},
                "size": {"type": "integer", "enum": [1, 2]},
                "tags": {"type": "object", "additionalProperties": {"type": "string"}},
                "spec": {"$ref": "#/defs/spec"},
                "ports": {"type": "array", "items": {"$ref": "#/defs/port"}},
                "arn": {"type": "string", "readOnly": true},
                "old": {"type": ["string", "null"], "deprecated": true}
            }
        }"##;
        let defs = meridian_value::decode_value(
            br##"{
                "spec": {"type": "object", "properties": {"replicas": {"type": "integer"}}},
                "port": {"type": "object", "properties": {"port": {"type": "integer"}, "next": {"$ref": "#/defs/port"}}}
            }"##,
        )
        .unwrap();
        let schema = meridian_value::decode_value(text).unwrap();
        let resolve = |r: &str| defs.as_map().unwrap().get(r.trim_start_matches("#/defs/"));
        let (params, open) = params_from_json_schema(&schema, &resolve);
        assert!(!open);
        let find = |n: &str| params.iter().find(|p| p.name == n).unwrap();
        assert!(find("name").required && find("name").kind == ParamKind::String);
        assert_eq!(find("name").description, "The name.");
        assert_eq!(find("size").values, ["1", "2"]);
        assert!(find("tags").kind == ParamKind::Map && find("tags").open);
        assert_eq!(find("spec").params[0].name, "replicas");
        assert_eq!(find("ports").kind, ParamKind::List);
        let item = |n: &str| {
            find("ports")
                .params
                .iter()
                .find(|p| p.name == n)
                .unwrap()
                .clone()
        };
        assert_eq!(item("port").kind, ParamKind::Integer);
        // The recursive reference ends instead of looping.
        assert!(item("next").params.is_empty());
        assert!(find("arn").computed);
        assert!(find("old").deprecated && find("old").kind == ParamKind::String);
        let schema = ResourceSchema::closed("t", "").with_params(params);
        assert_eq!(
            schema.at_path(&["spec", "replicas"]).unwrap().unwrap().kind,
            ParamKind::Integer
        );
        assert!(schema.at_path(&["spec", "nothing"]).is_none());
        assert!(schema.at_path(&[]).unwrap().is_none());
    }

    #[test]
    fn keys_taken_by_pattern_keep_a_mapping_open() {
        let text = br##"{
            "allOf": [{"$ref": "#/defs/base"}],
            "properties": {"restart": {"type": "string"}},
            "unevaluatedProperties": false
        }"##;
        let defs = meridian_value::decode_value(
            br##"{
                "base": {"type": "object", "properties": {"image": {"type": "string"}}, "patternProperties": {"^x-": {}}},
                "closed": {"type": "object", "properties": {"a": {"type": "string"}}, "additionalProperties": false},
                "patterned": {"type": "object", "properties": {"a": {"type": "string"}}, "additionalProperties": false, "patternProperties": {"^x-": {}}}
            }"##,
        )
        .unwrap();
        let resolve = |r: &str| defs.as_map().unwrap().get(r.trim_start_matches("#/defs/"));
        let schema = meridian_value::decode_value(text).unwrap();
        let (params, open) = params_from_json_schema(&schema, &resolve);
        assert!(open, "an allOf part with patternProperties opens the whole");
        assert_eq!(params.len(), 2);
        let closed = defs.as_map().unwrap().get("closed").unwrap();
        assert!(!params_from_json_schema(closed, &resolve).1);
        let patterned = defs.as_map().unwrap().get("patterned").unwrap();
        assert!(params_from_json_schema(patterned, &resolve).1);
    }

    #[test]
    fn a_schema_survives_json() {
        let schema = ResourceSchema::open("aws_instance", "An instance.")
            .param(
                ParamSchema::new("ami", ParamKind::String, "The image.")
                    .required()
                    .values(&["a", "b"]),
            )
            .param(
                ParamSchema::new("tags", ParamKind::Map, "")
                    .with_params(vec![ParamSchema::new("Name", ParamKind::String, "")])
                    .open(),
            )
            .param(ParamSchema::new("arn", ParamKind::String, "").computed())
            .from_source("hashicorp/aws 5.60.0");
        let text = serde_json::to_string(&schema).unwrap();
        assert!(text.contains("\"mapping\""), "{text}");
        assert!(
            !text.contains("deprecated"),
            "a false flag is left out: {text}"
        );
        let back: ResourceSchema = serde_json::from_str(&text).unwrap();
        assert_eq!(back, schema);
    }

    #[test]
    fn a_kind_survives_its_name() {
        for kind in [
            ParamKind::Any,
            ParamKind::String,
            ParamKind::Bool,
            ParamKind::Integer,
            ParamKind::Number,
            ParamKind::List,
            ParamKind::Map,
        ] {
            assert_eq!(ParamKind::from_name(kind.as_str()), kind);
        }
        assert_eq!(ParamKind::from_name("tensor"), ParamKind::Any);
    }

    #[test]
    fn a_type_name_is_shared_native_or_native_under_a_prefix() {
        assert_eq!(TypeName::read("file"), TypeName::Shared("file"));
        assert_eq!(
            TypeName::read("ansible.builtin.lineinfile"),
            TypeName::Native("ansible.builtin.lineinfile")
        );
        assert_eq!(TypeName::read("mysql::db"), TypeName::Native("mysql::db"));
        assert_eq!(
            TypeName::read("native/file"),
            TypeName::NativeNamedLikeShared("file")
        );
        // The prefix is read whatever follows it; whether the tool has such
        // a type is the target's to say.
        assert_eq!(
            TypeName::read("native/cron"),
            TypeName::NativeNamedLikeShared("cron")
        );
        assert_eq!(TypeName::read("native/file").tool_name(), "file");
        assert_eq!(TypeName::read("File"), TypeName::Native("File"));
        assert!(!TypeName::read("exec").is_native());
        assert!(TypeName::read("native/exec").is_native());
        assert_eq!(
            shared_type_names(),
            [
                "cron",
                "exec",
                "file",
                "group",
                "mount",
                "package",
                "packageRepository",
                "service",
                "user"
            ]
        );
    }

    #[test]
    fn a_repository_is_read_once_for_every_target() {
        let text = |s: &str| Value::String(s.to_owned());
        let mut r = resource(
            "packageRepository",
            &[
                ("name", text("nginx")),
                ("format", text("apt")),
                ("url", text("https://nginx.org/packages/debian")),
                ("distribution", text("bookworm")),
            ],
        );
        let repo = package_repository(&r).unwrap();
        assert!(repo.present);
        assert_eq!(
            repo.apt_line().unwrap(),
            "deb https://nginx.org/packages/debian bookworm main"
        );
        r.params.insert("name".to_owned(), text("../etc"));
        assert_eq!(package_repository(&r).unwrap_err().rule, "invalid-param");
        r.params.insert("name".to_owned(), text("nginx"));
        r.state = "latest".to_owned();
        assert_eq!(
            package_repository(&r).unwrap_err().rule,
            "unsupported-state"
        );
        r.state = String::new();
        r.params
            .insert("components".to_owned(), Value::List(vec![text("a b")]));
        assert_eq!(package_repository(&r).unwrap_err().rule, "invalid-param");
    }
}
