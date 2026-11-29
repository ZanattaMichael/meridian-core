//! Stage four: a document becomes its final files.

use std::collections::BTreeMap;
use std::net::IpAddr;

use meridian_sdk::Value;
use meridian_yaml::Yaml;

use crate::{
    CloudConfig, Group, Module, Package, Repository, User, WriteFile, SECRET_DROPIN_PATH,
    SECRET_MANIFEST_PATH, SECRET_UNIT_PATH, SECRET_WAIT_SECONDS,
};

/// The artifact's file names, shared with the runner. They are the names
/// cloud-init's NoCloud data source looks for, so the artifact is a seed
/// directory as it stands.
pub const USER_DATA_PATH: &str = "user-data";
pub const META_DATA_PATH: &str = "meta-data";

/// The first line cloud-init requires of a cloud-config document. Without
/// it, user-data is taken for a script or ignored.
const HEADER: &str = "#cloud-config";

/// Renders a document. This stage performs no mapping and no ordering:
/// everything it writes was decided by transform and sort, so the same
/// document always renders to the same bytes.
pub(crate) fn serialise(config: &CloudConfig) -> BTreeMap<String, String> {
    let mut document = Vec::new();
    // The keys follow the order of a first boot, as far as one list of files
    // allows: the deferred ones are written after the packages.
    if !config.files.is_empty() || !config.delivered.is_empty() {
        let mut files: Vec<Yaml> = config.files.iter().map(|f| file_node(&f.item)).collect();
        if !config.delivered.is_empty() {
            // The user-data writes the wait unit and the drop-in that orders
            // cloud-init's last stage after it. Neither holds a value; the
            // wait unit names the files Meridian delivers.
            files.push(plain_file(
                SECRET_UNIT_PATH,
                &secret_unit(&config.delivered),
            ));
            files.push(plain_file(SECRET_DROPIN_PATH, SECRET_DROPIN));
        }
        document.push(("write_files".to_owned(), Yaml::Seq(files)));
    }
    if !config.groups.is_empty() {
        let groups = config.groups.iter().map(|g| group_node(&g.item)).collect();
        document.push(("groups".to_owned(), Yaml::Seq(groups)));
    }
    if !config.users.is_empty() {
        // Listing any user replaces cloud-init's default list, which holds
        // the image's own login user. It is kept, because losing the account
        // a cloud's console and key injection rely on is not something a
        // document that adds a user asked for.
        let mut users = vec![Yaml::str("default")];
        users.extend(config.users.iter().map(|u| user_node(&u.item)));
        document.push(("users".to_owned(), Yaml::Seq(users)));
    }
    let (apt, yum): (Vec<&Repository>, Vec<&Repository>) = config
        .repositories
        .iter()
        .map(|r| &r.item)
        .partition(|r| r.apt_line.is_some());
    if !apt.is_empty() {
        let sources = apt
            .iter()
            .map(|r| {
                let line = r.apt_line.clone().unwrap_or_default();
                (
                    format!("{}.list", r.name),
                    Yaml::Map(vec![("source".to_owned(), Yaml::str(line))]),
                )
            })
            .collect();
        document.push((
            "apt".to_owned(),
            Yaml::Map(vec![("sources".to_owned(), Yaml::Map(sources))]),
        ));
    }
    if !yum.is_empty() {
        let repos = yum
            .iter()
            .map(|r| {
                let mut entry = vec![
                    ("name".to_owned(), Yaml::str(&r.name)),
                    ("baseurl".to_owned(), Yaml::str(&r.url)),
                    ("enabled".to_owned(), Yaml::Bool(true)),
                    ("gpgcheck".to_owned(), Yaml::Bool(r.key.is_some())),
                ];
                if let Some(key) = &r.key {
                    entry.push(("gpgkey".to_owned(), Yaml::str(key)));
                }
                (r.name.clone(), Yaml::Map(entry))
            })
            .collect();
        document.push(("yum_repos".to_owned(), Yaml::Map(repos)));
    }
    if !config.packages.is_empty() {
        let packages = config
            .packages
            .iter()
            .map(|p| package_node(&p.item))
            .collect();
        document.push(("packages".to_owned(), Yaml::Seq(packages)));
    }
    if !config.commands.is_empty() {
        // cloud-init writes every entry into one script and runs it with sh,
        // which carries on after a failure and reports only the last
        // command's status. This line makes the first failure stop the
        // script, so a resource never runs after one it depends on failed and
        // the boot is reported as failed.
        let mut commands = vec![Yaml::str("set -e")];
        commands.extend(config.commands.iter().map(Yaml::str));
        document.push(("runcmd".to_owned(), Yaml::Seq(commands)));
    }

    // The modules of cloud-init's own follow, under their keys: cloud-init
    // reads the document as one mapping, so their place in it means nothing.
    for module in &config.modules {
        let Module { key, value } = &module.item;
        document.push((key.clone(), value_node(value)));
    }

    let user_data = format!(
        "{HEADER}\n# Compiled by Meridian from the document {:?}. Change the document, not this file.\n{}",
        config.document,
        meridian_yaml::write(&Yaml::Map(document))
    );

    let mut meta = vec![(
        "instance-id".to_owned(),
        Yaml::str(format!("meridian-{}", config.document)),
    )];
    // An address reaches a machine but does not name it.
    if config.host.parse::<IpAddr>().is_err() {
        meta.push(("local-hostname".to_owned(), Yaml::str(&config.host)));
    }

    let mut out = BTreeMap::from([
        (USER_DATA_PATH.to_owned(), user_data),
        (
            META_DATA_PATH.to_owned(),
            meridian_yaml::write(&Yaml::Map(meta)),
        ),
    ]);
    // The seed directory is what cloud-init reads; this manifest is read by
    // Meridian's own runner, which writes each delivered file over SSH. It
    // names what to write and where, never a value.
    if !config.delivered.is_empty() {
        out.insert(
            SECRET_MANIFEST_PATH.to_owned(),
            secret_manifest(&config.delivered),
        );
    }
    out
}

/// A file cloud-init writes with a plain content and mode, no owner.
fn plain_file(path: &str, content: &str) -> Yaml {
    Yaml::Map(vec![
        ("path".to_owned(), Yaml::str(path)),
        ("content".to_owned(), Yaml::str(content)),
        ("permissions".to_owned(), Yaml::str("0644")),
    ])
}

/// The drop-in that makes cloud-init's last stage wait for the secrets.
const SECRET_DROPIN: &str =
    "[Unit]\nRequires=meridian-secrets.service\nAfter=meridian-secrets.service\n";

/// The oneshot unit that blocks the boot until every delivered file exists,
/// and fails the first boot if one never arrives within the timeout.
fn secret_unit(delivered: &[crate::Placed<WriteFile>]) -> String {
    let list = delivered
        .iter()
        .map(|f| format!("\"{}\"", f.item.path))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "[Unit]\n\
         Description=Wait for the secrets Meridian delivers over SSH\n\n\
         [Service]\n\
         Type=oneshot\n\
         RemainAfterExit=yes\n\
         TimeoutStartSec={SECRET_WAIT_SECONDS}\n\
         ExecStart=/bin/sh -c 'for f in {list}; do while [ ! -e \"$f\" ]; do sleep 1; done; done'\n"
    )
}

/// The JSON the runner reads to deliver each file: what to write, where, and
/// with what owner and mode. It never holds a secret's value.
fn secret_manifest(delivered: &[crate::Placed<WriteFile>]) -> String {
    let entry = |f: &WriteFile| {
        let or = |value: &str, default: &str| {
            if value.is_empty() {
                default.to_owned()
            } else {
                value.to_owned()
            }
        };
        Value::Map(BTreeMap::from([
            ("mode".to_owned(), Value::String(or(&f.permissions, "0600"))),
            ("group".to_owned(), Value::String(or(&f.group, "root"))),
            ("owner".to_owned(), Value::String(or(&f.owner, "root"))),
            ("path".to_owned(), Value::String(f.path.clone())),
            ("secret".to_owned(), Value::String(f.secret.clone())),
        ]))
    };
    let files: Vec<Value> = delivered.iter().map(|f| entry(&f.item)).collect();
    let manifest = Value::Map(BTreeMap::from([("files".to_owned(), Value::List(files))]));
    format!("{}\n", manifest.canonical())
}

/// Lays a file out in a fixed key order. Key order is part of the output's
/// identity, so it is decided here once.
fn file_node(file: &WriteFile) -> Yaml {
    let mut pairs = vec![
        ("path".to_owned(), Yaml::str(&file.path)),
        ("content".to_owned(), Yaml::str(&file.content)),
    ];
    // cloud-init takes both in one value and defaults each to root.
    let owner = match (file.owner.as_str(), file.group.as_str()) {
        ("", "") => String::new(),
        (owner, "") => owner.to_owned(),
        ("", group) => format!("root:{group}"),
        (owner, group) => format!("{owner}:{group}"),
    };
    if !owner.is_empty() {
        pairs.push(("owner".to_owned(), Yaml::Str(owner)));
    }
    if !file.permissions.is_empty() {
        pairs.push(("permissions".to_owned(), Yaml::str(&file.permissions)));
    }
    if !file.encoding.is_empty() {
        pairs.push(("encoding".to_owned(), Yaml::str(&file.encoding)));
    }
    if file.append {
        pairs.push(("append".to_owned(), Yaml::Bool(true)));
    }
    if file.defer {
        pairs.push(("defer".to_owned(), Yaml::Bool(true)));
    }
    Yaml::Map(pairs)
}

/// A group is its name, or its name over its members.
fn group_node(group: &Group) -> Yaml {
    if group.members.is_empty() {
        return Yaml::str(&group.name);
    }
    Yaml::Map(vec![(
        group.name.clone(),
        Yaml::Seq(group.members.iter().map(Yaml::str).collect()),
    )])
}

fn user_node(user: &User) -> Yaml {
    let mut pairs = vec![("name".to_owned(), Yaml::str(&user.name))];
    pairs.extend(
        user.fields
            .iter()
            .map(|(key, value)| (key.clone(), value_node(value))),
    );
    Yaml::Map(pairs)
}

/// A package is its name, or a name and version pair.
fn package_node(package: &Package) -> Yaml {
    if package.version.is_empty() {
        return Yaml::str(&package.name);
    }
    Yaml::Seq(vec![Yaml::str(&package.name), Yaml::str(&package.version)])
}

/// Renders a param value. Map keys arrive sorted, so a value serialises
/// identically every time.
fn value_node(value: &Value) -> Yaml {
    match value {
        Value::Null => Yaml::Null,
        Value::Bool(b) => Yaml::Bool(*b),
        Value::Int(i) => Yaml::Int(*i),
        Value::Uint(u) => Yaml::Uint(*u),
        Value::Float(f) => Yaml::Float(*f),
        Value::String(s) => Yaml::str(s),
        // A plugin is never sent a secret as a value; one would be written as its mask.
        Value::Secret(_) => Yaml::str(meridian_sdk::SENSITIVE),
        Value::List(items) => Yaml::Seq(items.iter().map(value_node).collect()),
        Value::Map(map) => Yaml::Map(
            map.iter()
                .map(|(key, value)| (key.clone(), value_node(value)))
                .collect(),
        ),
    }
}
