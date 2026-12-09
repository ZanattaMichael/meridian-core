//! Stage one: each IR resource becomes an entry in one of cloud-init's
//! modules, or, where cloud-init has no module for it, a first-boot command.
//!
//! Nothing is dropped. A type, state or param with no mapping is a refusal
//! that names what would have worked.

use std::collections::{BTreeMap, BTreeSet};

use meridian_sdk::rules;
use meridian_sdk::{
    CompileError, EdgeKind, Resource, ResourceGraph, ResourceSchema, TypeName, Value, Warning,
};

use crate::shell::{quote, split};
use crate::{
    own, refuse, warning, Command, Group, Item, Module, Package, Placed, User, WriteFile, NAME,
};

/// What the transform stage hands on.
pub(crate) struct Transformed {
    /// One entry per resource, in the tree's apply order.
    pub units: Vec<Placed<Item>>,
    /// The commands the notify edges amount to, in the order they run.
    pub handlers: Vec<Command>,
    pub warnings: Vec<Warning>,
}

/// The shared types, sorted.
const SHARED: &[&str] = &[
    "cron",
    "exec",
    "file",
    "group",
    "mount",
    "package",
    "packageRepository",
    "service",
    "user",
];

/// How an editor is told that any cloud-config module is a type: the key
/// the module is written under.
pub const NATIVE_PATTERN: &str = "<module>";

/// The cloud-config keys the shared types write. A module of one of these
/// names is reached through the shared type, so the two never write one key.
const SHARED_KEYS: &[(&str, &str)] = &[
    ("groups", "group"),
    ("packages", "package"),
    ("runcmd", "exec"),
    ("users", "user"),
    ("write_files", "file"),
];

/// Every IR resource type this target maps: the pattern every module fits,
/// then the shared six, sorted.
pub fn supported_resource_types() -> Vec<String> {
    let mut types = vec![NATIVE_PATTERN.to_owned()];
    types.extend(SHARED.iter().map(|t| (*t).to_owned()));
    types
}

/// What each resource type takes, for editors. The lists repeat what each
/// type's function accepts below; the tooling crate's schema conformance
/// test fails if the two ever disagree.
pub fn resource_schemas() -> Vec<ResourceSchema> {
    use meridian_sdk::schema::shared;
    vec![
        ResourceSchema::open(
            NATIVE_PATTERN,
            "Any cloud-config module, by the key it is written under: ntp, apt, timezone, \
             bootcmd. The params are the module's own keys, passed through as written; a \
             module whose value is not a mapping takes the one param value. It runs at the \
             point of the first boot cloud-init gives it, so nothing can depend on it or be \
             ordered before it. The document then compiles for cloud-init only.",
        ),
        shared(
            "cron",
            meridian_sdk::schema::CRON_PARAMS,
            &["command", "name"],
            &["present"],
            "present",
            &[],
        ),
        shared(
            "exec",
            &["chdir", "command", "creates", "removes", "shell"],
            &["command"],
            &[],
            "",
            &["run"],
        ),
        shared(
            "file",
            &[
                "append", "content", "encoding", "group", "mode", "owner", "path",
            ],
            &["path"],
            &["absent", "directory", "file", "present"],
            "present",
            &[],
        ),
        shared(
            "group",
            &["members", "name"],
            &["name"],
            &["present"],
            "present",
            &[],
        ),
        shared(
            "mount",
            meridian_sdk::schema::MOUNT_PARAMS,
            &["device", "fstype", "path"],
            &["mounted"],
            "mounted",
            &[],
        ),
        shared(
            "package",
            &["name", "version"],
            &["name"],
            &["present"],
            "present",
            &[],
        ),
        shared(
            "packageRepository",
            &["components", "distribution", "format", "key", "name", "url"],
            &["format", "name", "url"],
            &["present"],
            "present",
            &[],
        ),
        shared(
            "service",
            &["enabled", "name"],
            &["name"],
            &["reloaded", "restarted", "running", "started", "stopped"],
            "running",
            SERVICE_ACTIONS,
        ),
        shared(
            "user",
            &[
                "gecos",
                "groups",
                "home",
                "lock_passwd",
                "name",
                "primary_group",
                "shell",
                "ssh_authorized_keys",
                "sudo",
                "system",
                "uid",
            ],
            &["name"],
            &["present"],
            "present",
            &[],
        ),
    ]
}

pub(crate) fn transform(graph: &ResourceGraph) -> Result<Transformed, CompileError> {
    let mut units = Vec::with_capacity(graph.resources.len());
    let mut services = Vec::new();
    for resource in &graph.resources {
        // The shared types are checked the same way on every configuration
        // management target, so a document moves between tools without the
        // type rules changing under it.
        meridian_sdk::schema::check_shared(resource).map_err(|e| CompileError {
            target: NAME.to_owned(),
            ..e
        })?;
        // cloud-init reads the whole document once and evaluates nothing per
        // entry. Compiling the condition away would apply the resource on
        // every machine the condition was meant to exclude.
        if !resource.runtime_when.is_empty() {
            return Err(refuse(
                resource,
                &rules::UNSUPPORTED_RUNTIME_CONDITION,
                format!(
                    "resource carries runtimeWhen {:?}, which this target cannot express: \
                     cloud-init applies user-data as written and has no per-resource \
                     condition to compile it into. Put the test inside an exec resource's \
                     command if only a command depends on it",
                    resource.runtime_when
                ),
            ));
        }
        if resource.r#type == "service" {
            services.push(format!("{:?}", resource.id));
        }
        check_secrets(resource)?;
        units.push(Placed {
            id: resource.id.clone(),
            pos: resource.pos.clone(),
            item: item_for(resource, graph)?,
        });
    }

    let handlers = handlers(graph)?;
    let mut warnings = Vec::new();
    if !services.is_empty() {
        warnings.push(warning(
            "",
            format!(
                "cloud-init has no module for services, so {} {} compiled to systemctl \
                 commands that run at the end of the first boot; the image must use systemd",
                if services.len() == 1 {
                    "resource"
                } else {
                    "resources"
                },
                services.join(", ")
            ),
        ));
    }
    if !handlers.is_empty() {
        warnings.push(warning(
            "",
            "cloud-init applies user-data once and never sees a later change, so notify is \
             emulated: every notified action runs once, after all other first-boot commands, \
             whether or not the notifying resource changed anything"
                .to_owned(),
        ));
    }
    Ok(Transformed {
        units,
        handlers,
        warnings,
    })
}

/// The cloud-config module a native type names, when the type is one: a
/// key as cloud-init writes it, lower-case, with underscores or hyphens.
/// None of the six has a module of its own name, so `native/<name>` reaches
/// nothing here.
pub(crate) fn native_module(r: &Resource) -> Result<Option<&str>, CompileError> {
    match TypeName::read(&r.r#type) {
        TypeName::Shared(_) => Ok(None),
        TypeName::NativeNamedLikeShared(bare) => {
            let key = SHARED_KEYS
                .iter()
                .find(|(_, shared)| *shared == bare)
                .map_or("", |(key, _)| *key);
            let hint = if key.is_empty() {
                "a module is written by its key".to_owned()
            } else {
                format!("the shared type {bare} is what writes {key}, and a module is written by its key")
            };
            Err(refuse(
                r,
                &rules::UNSUPPORTED_RESOURCE_TYPE,
                format!(
                    "resource type {:?} names no cloud-config module: {hint}, such as ntp",
                    r.r#type
                ),
            ))
        }
        TypeName::Native(name) if is_key(name) => {
            if let Some((key, shared)) = SHARED_KEYS.iter().find(|(key, _)| *key == name) {
                return Err(refuse(
                    r,
                    &rules::UNSUPPORTED_RESOURCE_TYPE,
                    format!(
                        "resource type {key:?} is the key the shared type {shared} writes; \
                         write a {shared} resource, so that the two never write one key"
                    ),
                ));
            }
            Ok(Some(name))
        }
        TypeName::Native(_) => Err(unsupported_type(r)),
    }
}

/// Whether `name` is one of the keys the six shared types write, which no
/// module resource may write.
pub(crate) fn is_shared_key(name: &str) -> bool {
    SHARED_KEYS.iter().any(|(key, _)| *key == name)
}

/// Whether `name` is shaped like a cloud-config key.
fn is_key(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn unsupported_type(r: &Resource) -> CompileError {
    refuse(
        r,
        &rules::UNSUPPORTED_RESOURCE_TYPE,
        format!(
            "unsupported resource type {:?} on this target: it is not one of the shared types \
             ({}), and a cloud-config module is written by its key, such as ntp or apt",
            r.r#type,
            SHARED.join(", ")
        ),
    )
}

/// Refuses a secret anywhere but the content of a `file` resource, which is
/// the one place this target can carry one without putting it into user-data.
fn check_secrets(r: &Resource) -> Result<(), CompileError> {
    let holds = |value: &Value| meridian_sdk::holds_secret(value);
    if !r.params.values().any(holds) {
        return Ok(());
    }
    if r.r#type == "file" {
        let content_is_a_secret = matches!(r.params.get("content"), Some(Value::Secret(_)));
        let elsewhere = r
            .params
            .iter()
            .any(|(name, value)| name != "content" && holds(value));
        if content_is_a_secret && !elsewhere {
            return Ok(());
        }
    }
    Err(refuse(
        r,
        &own::SECRET_NOT_DELIVERABLE,
        format!(
            "a secret is used in a param of resource {:?} (type {:?}), where this target cannot \
             carry it without writing the value into user-data, which the instance metadata \
             service exposes. Only a `file` resource's `content` may hold one: Meridian writes \
             that file over SSH after the first boot",
            r.id, r.r#type
        ),
    ))
}

/// A resource whose type is a cloud-config module: its params are the
/// module's own keys as written, or, for a module whose value is not a
/// mapping, the one param `value`. Nothing is checked against what the
/// module takes; a key it does not have is cloud-init's to refuse when it
/// validates the user-data, until the schema is synced and the editor
/// reports it in place.
fn module(r: &Resource, key: &str) -> Result<Item, CompileError> {
    if !r.state.is_empty() {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_STATE,
            format!(
                "resource type {key:?} accepts no state on this target: a module's own keys \
                 say what it does, got {:?}",
                r.state
            ),
        ));
    }
    for (name, value) in &r.params {
        if *value == Value::Null {
            return Err(refuse(r, &rules::EMPTY_PARAM, empty(name, r)));
        }
    }
    let value = match r.params.get("value") {
        Some(_) if r.params.len() > 1 => {
            return Err(refuse(
                r,
                &rules::INVALID_PARAM,
                format!(
                    "param \"value\" is the whole value of module {key}, and stands alone; \
                     write the module's keys as params instead, or only value"
                ),
            ));
        }
        Some(value) => value.clone(),
        None if r.params.is_empty() => {
            return Err(refuse(
                r,
                &rules::MISSING_PARAM,
                format!(
                    "module {key} was given nothing to write: its keys as params, or the one \
                     param value"
                ),
            ));
        }
        None => Value::Map(r.params.clone()),
    };
    Ok(Item::Module(Module {
        key: key.to_owned(),
        value,
    }))
}

fn item_for(r: &Resource, graph: &ResourceGraph) -> Result<Item, CompileError> {
    if let Some(key) = native_module(r)? {
        return module(r, key);
    }
    match r.r#type.as_str() {
        "package" => package(r),
        "packageRepository" => repository(r),
        "cron" => cron(r),
        "mount" => mount(r),
        "file" => file(r, graph),
        "user" => user(r),
        "group" => group(r),
        "service" => service(r),
        "exec" => {
            accept(r, &["chdir", "command", "creates", "removes", "shell"])?;
            no_state(r)?;
            Ok(Item::Commands(vec![exec_command(r)?]))
        }
        _ => Err(unsupported_type(r)),
    }
}

fn package(r: &Resource) -> Result<Item, CompileError> {
    accept(r, &["name", "version"])?;
    state(
        r,
        &["present"],
        "present",
        "cloud-init installs packages on a first boot; it cannot remove one or follow the latest",
    )?;
    Ok(Item::Package(Package {
        name: required(r, "name")?.to_owned(),
        version: text(r, "version")?.unwrap_or_default().to_owned(),
    }))
}

/// A `cron` job: a file under `/etc/cron.d`, which cloud-init writes once.
fn cron(r: &Resource) -> Result<Item, CompileError> {
    let job = meridian_sdk::schema::cron_job(r).map_err(|e| CompileError {
        target: NAME.to_owned(),
        ..e
    })?;
    if !job.present {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_STATE,
            "cloud-init writes a cron job on a first boot; it cannot remove one".to_owned(),
        ));
    }
    if !job
        .name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(refuse(
            r,
            &rules::INVALID_PARAM,
            format!(
                "the name {:?} becomes a file in /etc/cron.d: use letters, digits, `-` and `_`",
                job.name
            ),
        ));
    }
    Ok(Item::File(WriteFile {
        path: format!("/etc/cron.d/{}", job.name),
        content: format!(
            "# Meridian: {}\n{} {} {} {} {} {} {}\n",
            job.name, job.minute, job.hour, job.day, job.month, job.weekday, job.user, job.command
        ),
        permissions: "0644".to_owned(),
        ..WriteFile::default()
    }))
}

/// A `mount`: its line added to /etc/fstab and mounted at the end of the
/// first boot. cloud-init's own `mounts` module runs before packages are
/// installed, so an NFS mount would find no client; a command runs after.
fn mount(r: &Resource) -> Result<Item, CompileError> {
    let m = meridian_sdk::schema::mount(r).map_err(|e| CompileError {
        target: NAME.to_owned(),
        ..e
    })?;
    if m.state != "mounted" {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_STATE,
            "cloud-init mounts a filesystem on a first boot; it cannot unmount or remove one"
                .to_owned(),
        ));
    }
    let line = format!("{} {} {} {} 0 0", m.device, m.path, m.fstype, m.options);
    Ok(Item::Commands(vec![format!(
        "mkdir -p {path} && printf '%s\\n' {line} >> /etc/fstab && mount {path}",
        path = quote(&m.path),
        line = quote(&line),
    )]))
}

/// A `packageRepository`: an entry under `apt: sources:` or `yum_repos:`.
/// cloud-init adds a repository on a first boot and never removes one; an
/// apt key is taken as its text or id, not a URL.
fn repository(r: &Resource) -> Result<Item, CompileError> {
    let repo = meridian_sdk::schema::package_repository(r).map_err(|e| CompileError {
        target: NAME.to_owned(),
        ..e
    })?;
    if !repo.present {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_STATE,
            "cloud-init adds a repository on a first boot; it cannot remove one".to_owned(),
        ));
    }
    let apt_line = repo.apt_line();
    if apt_line.is_some() && repo.key.is_some() {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_PARAM,
            "cloud-init takes an apt key as its text or its id, not a URL; write the native \
             apt module with sources.<name>.key instead"
                .to_owned(),
        ));
    }
    Ok(Item::Repository(crate::Repository {
        name: repo.name,
        apt_line,
        url: repo.url,
        key: repo.key,
    }))
}

fn file(r: &Resource, graph: &ResourceGraph) -> Result<Item, CompileError> {
    if r.state == "link" {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_STATE,
            "cloud-init has no module for links; write an exec resource that runs ln -s".to_owned(),
        ));
    }
    accept(
        r,
        &[
            "append", "content", "encoding", "group", "mode", "owner", "path",
        ],
    )?;
    let state = state(
        r,
        &["absent", "directory", "file", "present"],
        "present",
        "",
    )?;
    let path = required(r, "path")?;
    if !path.starts_with('/') {
        return Err(refuse(
            r,
            &rules::INVALID_PATH,
            format!(
                "path {path:?} is not absolute; a first boot has no working directory to \
                 resolve it against"
            ),
        ));
    }
    let owner = text(r, "owner")?.unwrap_or_default();
    let group = text(r, "group")?.unwrap_or_default();
    let mode = text(r, "mode")?.unwrap_or_default();

    // Only a file with content has a module of its own. The other two states
    // are one command each, and the params that describe content mean nothing
    // to them.
    let only_content = |state: &str| {
        for name in ["append", "content", "encoding"] {
            if r.params.contains_key(name) {
                return Err(refuse(
                    r,
                    &rules::PARAM_CONFLICTS_WITH_STATE,
                    format!("param {name:?} does not apply to a file in state {state:?}"),
                ));
            }
        }
        Ok(())
    };
    match state {
        "directory" => {
            only_content(state)?;
            let mut argv = vec!["install", "-d"];
            for (flag, value) in [("-m", mode), ("-o", owner), ("-g", group)] {
                if !value.is_empty() {
                    argv.extend([flag, value]);
                }
            }
            argv.push(path);
            Ok(Item::Commands(vec![line(&argv)]))
        }
        "absent" => {
            only_content(state)?;
            for name in ["group", "mode", "owner"] {
                if r.params.contains_key(name) {
                    return Err(refuse(
                        r,
                        &rules::UNSUPPORTED_PARAM,
                        format!("param {name:?} does not apply to a file in state \"absent\""),
                    ));
                }
            }
            if path.split('/').all(|part| part.is_empty() || part == ".") {
                return Err(refuse(
                    r,
                    &rules::INVALID_PATH,
                    format!("refusing to compile the removal of {path:?}"),
                ));
            }
            Ok(Item::Commands(vec![line(&["rm", "-rf", "--", path])]))
        }
        _ => {
            // A file whose content is a secret is never written by
            // cloud-init: user-data is readable through the instance metadata
            // service. Meridian writes it over SSH after the first boot,
            // owner-only, and the compiled user-data waits for it.
            if let Some(Value::Secret(slot)) = r.params.get("content") {
                let name = graph.secret_name(*slot).unwrap_or_default().to_owned();
                if name.is_empty() {
                    return Err(refuse(
                        r,
                        &own::SECRET_NOT_DELIVERABLE,
                        format!(
                            "the secret in the content of {path:?} is not named by the document"
                        ),
                    ));
                }
                if flag(r, "append")?.unwrap_or(false) {
                    return Err(refuse(
                        r,
                        &own::SECRET_NOT_DELIVERABLE,
                        format!("the secret in the content of {path:?} cannot be appended to"),
                    ));
                }
                // The issue asks for a root-only file. A group bit is a
                // service group's business; a bit for anyone else is not, and
                // would make the secret readable by every user on the host.
                if let Some(why) = too_open_for_a_secret(mode) {
                    return Err(refuse(r, &own::SECRET_NOT_DELIVERABLE, why));
                }
                return Ok(Item::File(WriteFile {
                    path: path.to_owned(),
                    content: String::new(),
                    owner: owner.to_owned(),
                    group: group.to_owned(),
                    // A secret with no stated mode is written owner-only.
                    permissions: if mode.is_empty() {
                        "0600".to_owned()
                    } else {
                        mode.to_owned()
                    },
                    encoding: String::new(),
                    append: false,
                    defer: false,
                    delivered: true,
                    secret: name,
                }));
            }
            let Some(content) = text(r, "content")? else {
                return Err(refuse(
                    r,
                    &rules::MISSING_PARAM,
                    format!(
                        "resource type \"file\" requires param \"content\" on this target: \
                         cloud-init writes whole files, and without content it would empty {path}"
                    ),
                ));
            };
            Ok(Item::File(WriteFile {
                path: path.to_owned(),
                content: content.to_owned(),
                owner: owner.to_owned(),
                group: group.to_owned(),
                permissions: mode.to_owned(),
                encoding: text(r, "encoding")?.unwrap_or_default().to_owned(),
                append: flag(r, "append")?.unwrap_or(false),
                defer: false,
                delivered: false,
                secret: String::new(),
            }))
        }
    }
}

/// The reason a stated mode is too open for a delivered secret, or `None` when
/// only its owner, or its owner and the group, can read it.
fn too_open_for_a_secret(mode: &str) -> Option<String> {
    if mode.is_empty() {
        return None;
    }
    // `validate` has already refused anything that is not three or four octal
    // digits, so this parses.
    let bits = u32::from_str_radix(mode, 8).unwrap_or_default();
    ((bits & 0o007) != 0).then(|| {
        format!(
            "mode {mode:?} on a delivered secret lets every user on the host read it; \
             use \"0600\", or \"0640\" for the service's group"
        )
    })
}

fn user(r: &Resource) -> Result<Item, CompileError> {
    // Each IR param and cloud-init's own name for it.
    const PARAMS: [(&str, &str); 11] = [
        ("gecos", "gecos"),
        ("groups", "groups"),
        ("home", "homedir"),
        ("lock_passwd", "lock_passwd"),
        ("name", ""),
        ("primary_group", "primary_group"),
        ("shell", "shell"),
        ("ssh_authorized_keys", "ssh_authorized_keys"),
        ("sudo", "sudo"),
        ("system", "system"),
        ("uid", "uid"),
    ];
    accept(r, &PARAMS.map(|(name, _)| name))?;
    state(
        r,
        &["present"],
        "present",
        "cloud-init creates users on a first boot and cannot remove one; \
         use an exec resource to remove an account the image ships with",
    )?;
    let name = required(r, "name")?.to_owned();

    let mut fields = BTreeMap::new();
    for (param, native) in PARAMS {
        if native.is_empty() || !r.params.contains_key(param) {
            continue;
        }
        let value = match param {
            "groups" | "ssh_authorized_keys" => Value::List(
                texts(r, param)?
                    .into_iter()
                    .map(Value::String)
                    .collect::<Vec<_>>(),
            ),
            "lock_passwd" | "system" => Value::Bool(flag(r, param)?.unwrap_or(false)),
            "uid" => match &r.params[param] {
                value @ (Value::Int(_) | Value::Uint(_)) => value.clone(),
                other => return Err(wrong_shape(r, param, "a whole number", other)),
            },
            // One rule or several.
            "sudo" => match &r.params[param] {
                Value::List(_) => Value::List(
                    texts(r, param)?
                        .into_iter()
                        .map(Value::String)
                        .collect::<Vec<_>>(),
                ),
                _ => Value::String(text(r, param)?.unwrap_or_default().to_owned()),
            },
            _ => Value::String(text(r, param)?.unwrap_or_default().to_owned()),
        };
        fields.insert(native.to_owned(), value);
    }
    Ok(Item::User(User { name, fields }))
}

fn group(r: &Resource) -> Result<Item, CompileError> {
    accept(r, &["members", "name"])?;
    state(
        r,
        &["present"],
        "present",
        "cloud-init creates groups on a first boot and cannot remove one",
    )?;
    Ok(Item::Group(Group {
        name: required(r, "name")?.to_owned(),
        members: if r.params.contains_key("members") {
            texts(r, "members")?
        } else {
            Vec::new()
        },
    }))
}

const SERVICE_ACTIONS: &[&str] = &["reload", "restart", "start", "stop"];

fn service(r: &Resource) -> Result<Item, CompileError> {
    accept(r, &["enabled", "name"])?;
    let state = state(
        r,
        &["reloaded", "restarted", "running", "started", "stopped"],
        "running",
        "",
    )?;
    let name = required(r, "name")?;
    let enabled = flag(r, "enabled")?;
    let systemctl = |words: &[&str]| {
        let mut argv = vec!["systemctl"];
        argv.extend(words);
        argv.push(name);
        line(&argv)
    };

    let commands = match (state, enabled) {
        // Enabling and starting, or disabling and stopping, is one command.
        ("running" | "started", Some(true)) => vec![systemctl(&["enable", "--now"])],
        ("stopped", Some(false)) => vec![systemctl(&["disable", "--now"])],
        _ => {
            let mut commands = Vec::new();
            match enabled {
                Some(true) => commands.push(systemctl(&["enable"])),
                Some(false) => commands.push(systemctl(&["disable"])),
                None => {}
            }
            commands.push(systemctl(&[match state {
                "stopped" => "stop",
                "restarted" => "restart",
                "reloaded" => "reload",
                _ => "start",
            }]));
            commands
        }
    };
    Ok(Item::Commands(commands))
}

/// The words of a command as the line of shell that runs exactly them.
fn line<S: AsRef<str>>(words: &[S]) -> Command {
    words
        .iter()
        .map(|word| quote(word.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The one entry an exec resource is, with its guards compiled in.
fn exec_command(r: &Resource) -> Result<Command, CompileError> {
    let command = required(r, "command")?;
    let shell = flag(r, "shell")?.unwrap_or(false);
    let chdir = text(r, "chdir")?;

    let mut conditions = Vec::new();
    if let Some(path) = text(r, "creates")? {
        conditions.push(format!("[ ! -e {} ]", quote(path)));
    }
    if let Some(path) = text(r, "removes")? {
        conditions.push(format!("[ -e {} ]", quote(path)));
    }
    let conditions = conditions.join(" && ");

    // Every entry under runcmd ends up in one script, so a directory change
    // is kept in a subshell or it would outlive the command.
    if shell {
        // The author's own line of shell. The pieces around it are joined by
        // newlines because it may end in a comment, which would swallow
        // anything put after it on its line.
        let mut body = command.trim_end().to_owned();
        if let Some(dir) = chdir {
            body = format!("(\ncd {} || exit\n{body}\n)", quote(dir));
        }
        if !conditions.is_empty() {
            body = format!("if {conditions}; then\n{body}\nfi");
        }
        return Ok(body);
    }

    // No shell was asked for, so the command is split into words here and
    // each is quoted: the script runs those words and expands nothing.
    let argv = split(command).map_err(|why| {
        refuse(
            r,
            &rules::INVALID_PARAM,
            format!(
                "command {command:?} cannot be split into words: {why}. \
                 Set shell: true if it is meant as a line of shell"
            ),
        )
    })?;
    if argv.is_empty() {
        return Err(refuse(r, &rules::EMPTY_PARAM, empty("command", r)));
    }
    let mut body = line(&argv);
    if let Some(dir) = chdir {
        body = format!("( cd {} && {body} )", quote(dir));
    }
    if !conditions.is_empty() {
        body = format!("if {conditions}; then {body}; fi");
    }
    Ok(body)
}

/// The name a notify edge is deduplicated by: two notifiers of the same
/// action on the same resource run it once.
fn handler_name(action: &str, resource: &str) -> String {
    format!("{action} {resource}")
}

/// The commands the document's notify edges amount to, each once, in name
/// order so the same document always compiles to the same bytes.
fn handlers(graph: &ResourceGraph) -> Result<Vec<Command>, CompileError> {
    let mut seen = BTreeSet::new();
    let mut named = Vec::new();
    for edge in graph.edges_of_kind(EdgeKind::Notify) {
        let Some(to) = graph.resource(&edge.to) else {
            // The core already rejects an edge to an unknown resource; this
            // guards against a tree assembled some other way.
            let from = graph.resource(&edge.from).cloned().unwrap_or_default();
            return Err(refuse(
                &from,
                &rules::UNKNOWN_NOTIFY_TARGET,
                format!("notifies an unknown resource {:?}", edge.to),
            ));
        };
        let name = handler_name(&edge.action, &edge.to);
        if seen.insert(name.clone()) {
            named.push((name, handler_for(to, &edge.action)?));
        }
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(named.into_iter().map(|(_, command)| command).collect())
}

/// The command that performs one action on one resource.
fn handler_for(r: &Resource, action: &str) -> Result<Command, CompileError> {
    let unsupported = |supported: &[&str]| {
        refuse(
            r,
            &rules::UNSUPPORTED_ACTION,
            format!(
                "resource type {:?} does not support notify action {:?} on this target (supported: {})",
                r.r#type,
                action,
                supported.join(", ")
            ),
        )
    };
    // A module is applied once, at its own point of the first boot, and
    // there is no command that runs it again.
    if let Some(key) = native_module(r)? {
        return Err(refuse(
            r,
            &rules::UNSUPPORTED_ACTION,
            format!(
                "resource type {key:?} is a cloud-config module, which cloud-init applies \
                 once and cannot be asked to run again, got action {action:?}"
            ),
        ));
    }
    match r.r#type.as_str() {
        "service" => {
            if !SERVICE_ACTIONS.contains(&action) {
                return Err(unsupported(SERVICE_ACTIONS));
            }
            Ok(line(&["systemctl", action, required(r, "name")?]))
        }
        "exec" => {
            if action != "run" {
                return Err(unsupported(&["run"]));
            }
            exec_command(r)
        }
        _ => Err(refuse(
            r,
            &rules::UNSUPPORTED_ACTION,
            format!(
                "resource type {:?} cannot be notified on this target, got action {:?}",
                r.r#type, action
            ),
        )),
    }
}

/// Refuses any param outside `accepted`, and any param with no value.
fn accept(r: &Resource, accepted: &[&str]) -> Result<(), CompileError> {
    for (name, value) in &r.params {
        if !accepted.contains(&name.as_str()) {
            return Err(refuse(
                r,
                &rules::UNSUPPORTED_PARAM,
                format!(
                    "resource type {:?} does not accept param {:?} on this target (accepted: {})",
                    r.r#type,
                    name,
                    accepted.join(", ")
                ),
            ));
        }
        if *value == Value::Null {
            return Err(refuse(r, &rules::EMPTY_PARAM, empty(name, r)));
        }
    }
    Ok(())
}

fn empty(name: &str, r: &Resource) -> String {
    format!(
        "param {:?} on resource type {:?} has no value",
        name, r.r#type
    )
}

fn wrong_shape(r: &Resource, name: &str, wanted: &str, got: &Value) -> CompileError {
    let hint = match got {
        Value::Int(_) | Value::Uint(_) | Value::Float(_) | Value::Bool(_)
            if wanted == "a string" =>
        {
            "; quote it if it is meant as text"
        }
        _ => "",
    };
    refuse(
        r,
        &rules::INVALID_PARAM,
        format!(
            "param {:?} on resource type {:?} must be {wanted}, got {}{hint}",
            name,
            r.r#type,
            got.describe()
        ),
    )
}

/// A string param, if the resource has it.
fn text<'a>(r: &'a Resource, name: &str) -> Result<Option<&'a str>, CompileError> {
    match r.params.get(name) {
        None => Ok(None),
        Some(Value::String(s)) if s.is_empty() => {
            Err(refuse(r, &rules::EMPTY_PARAM, empty(name, r)))
        }
        Some(Value::String(s)) => Ok(Some(s)),
        Some(other) => Err(wrong_shape(r, name, "a string", other)),
    }
}

/// A string param the resource must have.
fn required<'a>(r: &'a Resource, name: &str) -> Result<&'a str, CompileError> {
    text(r, name)?.ok_or_else(|| {
        refuse(
            r,
            &rules::MISSING_PARAM,
            format!(
                "resource type {:?} requires param {:?} on this target",
                r.r#type, name
            ),
        )
    })
}

fn flag(r: &Resource, name: &str) -> Result<Option<bool>, CompileError> {
    match r.params.get(name) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(other) => Err(wrong_shape(r, name, "true or false", other)),
    }
}

/// A param that is one string or a list of them.
fn texts(r: &Resource, name: &str) -> Result<Vec<String>, CompileError> {
    let wrong = |got: &Value| wrong_shape(r, name, "a string or a list of strings", got);
    match r.params.get(name) {
        None => Ok(Vec::new()),
        Some(Value::String(s)) if !s.is_empty() => Ok(vec![s.clone()]),
        Some(Value::List(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(s) if !s.is_empty() => Ok(s.clone()),
                other => Err(wrong(other)),
            })
            .collect(),
        Some(other) => Err(wrong(other)),
    }
}

/// The resource's state, checked against what the type accepts here. `why`
/// explains a short list to an author who expected more of it.
fn state<'a>(
    r: &'a Resource,
    accepted: &[&'static str],
    default: &'static str,
    why: &str,
) -> Result<&'a str, CompileError> {
    if r.state.is_empty() {
        return Ok(default);
    }
    if accepted.contains(&r.state.as_str()) {
        return Ok(&r.state);
    }
    let why = if why.is_empty() {
        String::new()
    } else {
        format!(": {why}")
    };
    Err(refuse(
        r,
        &rules::UNSUPPORTED_STATE,
        format!(
            "resource type {:?} does not accept state {:?} on this target (accepted: {}){why}",
            r.r#type,
            r.state,
            accepted.join(", ")
        ),
    ))
}

/// exec is the escape hatch: there is no state to converge on, only a
/// command to run.
fn no_state(r: &Resource) -> Result<(), CompileError> {
    if r.state.is_empty() {
        return Ok(());
    }
    Err(refuse(
        r,
        &rules::UNSUPPORTED_STATE,
        format!(
            "resource type {:?} accepts no state on this target, got {:?}",
            r.r#type, r.state
        ),
    ))
}
