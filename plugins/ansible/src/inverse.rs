//! The inverse of a compiled play: the play `meridian destroy` runs to remove
//! what the forward play made.
//!
//! It is derived from the artifact the plugin itself wrote, so nothing about
//! the document is needed again, and it is written in reverse task order so a
//! service is stopped before the package it needs is removed. A task whose
//! module has an absent (or stopped) state becomes that state; a task whose
//! module has none is left in place and reported.

use meridian_import::yaml::{self, Rules};
use meridian_yaml::Yaml;

use crate::emit::value_node;

/// The file the destroy play is written to, beside the forward play.
pub const DESTROY_PLAYBOOK_PATH: &str = "playbook.destroy.yml";

/// A task the inverse cannot remove, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    pub resource: String,
    pub reason: String,
}

/// The destroy play, as the YAML to write, and the resources it cannot
/// remove. `playbook` is the text of the compiled `playbook.yml`.
pub(crate) fn destroy_playbook(playbook: &str) -> Result<(String, Vec<Kept>), String> {
    let documents = yaml::read(crate::PLAYBOOK_PATH, playbook, Rules::Yaml11)
        .map_err(|e| format!("reading the compiled playbook: {e}"))?;
    let document = documents
        .into_iter()
        .next()
        .ok_or_else(|| "the compiled playbook is empty".to_owned())?;
    // A playbook is a sequence of plays; the artifact is always one play.
    let play = match document.as_seq().and_then(|plays| plays.first()) {
        Some(play) => play.clone(),
        None => document.clone(),
    };
    let name = play
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or_default()
        .to_owned();
    let hosts = play
        .get("hosts")
        .and_then(|n| n.as_str())
        .unwrap_or_default()
        .to_owned();
    let tasks = play
        .get("tasks")
        .and_then(|n| n.as_seq())
        .ok_or_else(|| "the compiled playbook has no tasks".to_owned())?;

    let mut inverse = Vec::with_capacity(tasks.len());
    let mut kept = Vec::new();
    // Reverse order: what was made last is removed first.
    for task in tasks.iter().rev() {
        match inverse_task(task) {
            Ok(nodes) => inverse.extend(nodes),
            Err((resource, reason)) => kept.push(Kept { resource, reason }),
        }
    }

    let document = Yaml::Seq(vec![Yaml::Map(vec![
        ("name".to_owned(), Yaml::str(name)),
        ("hosts".to_owned(), Yaml::str(hosts)),
        ("tasks".to_owned(), Yaml::Seq(inverse)),
    ])]);
    Ok((format!("---\n{}", meridian_yaml::write(&document)), kept))
}

/// The tasks that remove what `task` made, or the resource and the reason it
/// cannot. Almost always one task; a mount takes two.
fn inverse_task(task: &meridian_import::yaml::Node) -> Result<Vec<Yaml>, (String, String)> {
    let map = task
        .as_map()
        .ok_or_else(|| (String::new(), "a task is not a mapping".to_owned()))?;
    let field = |key: &str| map.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let resource = field("name")
        .and_then(|n| n.as_str())
        .unwrap_or_default()
        .to_owned();
    // The module is the one key whose value is a mapping; the keys beside it
    // are the structural ones, `name`, `notify`, `when` and `no_log`.
    let (module, args) = map
        .iter()
        .find_map(|(k, v)| v.as_map().map(|m| (k.clone(), m)))
        .ok_or_else(|| (resource.clone(), "the task names no module".to_owned()))?;
    let arg = |key: &str| args.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let absent = |key: &str| -> Result<Vec<(String, Yaml)>, (String, String)> {
        let value = arg(key).ok_or_else(|| {
            (
                resource.clone(),
                format!("the {module} task has no {key} to identify what it made"),
            )
        })?;
        Ok(vec![
            (key.to_owned(), value_node(&value.value())),
            ("state".to_owned(), Yaml::str("absent")),
        ])
    };
    let when = field("when").and_then(|n| n.as_str());

    match module.as_str() {
        "ansible.builtin.service" => {
            let name = arg("name")
                .ok_or_else(|| (resource.clone(), "the service task has no name".to_owned()))?;
            Ok(vec![task_node(
                &resource,
                "ansible.builtin.service",
                vec![
                    ("name".to_owned(), value_node(&name.value())),
                    ("state".to_owned(), Yaml::str("stopped")),
                    ("enabled".to_owned(), Yaml::Bool(false)),
                ],
                when,
            )])
        }
        "ansible.builtin.package"
        | "ansible.builtin.user"
        | "ansible.builtin.group"
        | "ansible.builtin.deb822_repository"
        | "ansible.builtin.yum_repository" => {
            Ok(vec![task_node(&resource, &module, absent("name")?, when)])
        }
        // A `cron` job with `state: absent` is found by `name` **and** `user`
        // (and by `cron_file` when one is used). The forward task carries the
        // user it ran the job as and the file it wrote to, so the inverse
        // carries them too; without them a job for any user other than the
        // connecting one, or in a file of its own, is looked for in the wrong
        // crontab and stays behind.
        "ansible.builtin.cron" => {
            let mut args = absent("name")?;
            if let Some(user) = arg("user") {
                args.insert(1, ("user".to_owned(), value_node(&user.value())));
            }
            if let Some(cron_file) = arg("cron_file") {
                args.push(("cron_file".to_owned(), value_node(&cron_file.value())));
            }
            Ok(vec![task_node(&resource, &module, args, when)])
        }
        // A directory with `state: absent` is removed recursively, together
        // with whatever else was put inside it (`/etc/nginx/conf.d`,
        // `/opt/app`, …). Meridian removes only what the document made, so a
        // directory is left for the user to remove by hand.
        "ansible.builtin.file"
            if arg("state").and_then(|state| state.as_str()) == Some("directory") =>
        {
            Err((
                resource,
                "a directory is removed recursively, so Meridian will not remove what a \
                 directory resource made; remove it by hand"
                    .to_owned(),
            ))
        }
        "ansible.builtin.file" => Ok(vec![task_node(
            &resource,
            "ansible.builtin.file",
            absent("path")?,
            when,
        )]),
        // A file written with literal content is a `copy`, a download is a
        // `get_url`; removing either is the `file` module's absent state on
        // the path it wrote.
        "ansible.builtin.copy" | "ansible.builtin.get_url" => Ok(vec![task_node(
            &resource,
            "ansible.builtin.file",
            absent("dest")?,
            when,
        )]),
        // A `mount` writes an /etc/fstab entry and mounts the device. Its
        // `state: absent` removes both **and** the mount point when it is an
        // empty directory — a path such as `/srv` or `/var/lib/docker` that
        // usually existed before Meridian. Meridian removes only what the
        // document made, so the inverse unmounts, then removes the fstab
        // entry alone, and leaves the mount point (as Chef, Puppet, OpenVox
        // and Salt do). A native task may name a fstab of its own (`fstab:`);
        // both tasks carry it, as the `cron` inverse carries `cron_file`, or
        // `absent_from_fstab` edits `/etc/fstab` and the entry the resource
        // wrote to another file stays and comes back on reboot.
        "ansible.posix.mount" => {
            // `state: absent` is the module's own removal, which took the
            // mount point with it: the mount point it made is gone, and the
            // fstab entry and the mount go with it, so there is nothing left
            // to invert. A document that carried `force` compiles to it
            // (`transform.rs`, `mount_absent_tasks`).
            if arg("state").and_then(|state| state.as_str()) == Some("absent") {
                return Ok(Vec::new());
            }
            // `absent` compiles to this same pair (`transform.rs`
            // `mount_absent_tasks`), so a task that already names
            // `absent_from_fstab` has nothing left to remove: the entry is
            // gone and the mount point was never touched. Inverting it would
            // write the pair twice.
            if arg("state").and_then(|state| state.as_str()) == Some("absent_from_fstab") {
                return Ok(Vec::new());
            }
            let path = arg("path").ok_or_else(|| {
                (
                    resource.clone(),
                    "the ansible.posix.mount task has no path to identify what it made".to_owned(),
                )
            })?;
            let path = value_node(&path.value());
            let fstab = arg("fstab").map(|f| ("fstab".to_owned(), value_node(&f.value())));
            let mut unmounted = vec![
                ("path".to_owned(), path.clone()),
                ("state".to_owned(), Yaml::str("unmounted")),
            ];
            let mut absent = vec![
                ("path".to_owned(), path),
                ("state".to_owned(), Yaml::str("absent_from_fstab")),
            ];
            if let Some(fstab) = fstab {
                unmounted.push(fstab.clone());
                absent.push(fstab);
            }
            Ok(vec![
                task_node(&resource, &module, unmounted, when),
                task_node(&resource, &module, absent, when),
            ])
        }
        other => Err((
            resource,
            format!("{other} has no absent state, so Meridian cannot remove what it made"),
        )),
    }
}

/// One task of the inverse: named after the resource, carrying the module and
/// its arguments, and the forward task's `when` when it had one.
fn task_node(resource: &str, module: &str, args: Vec<(String, Yaml)>, when: Option<&str>) -> Yaml {
    let mut pairs = vec![
        ("name".to_owned(), Yaml::str(resource)),
        (module.to_owned(), Yaml::Map(args)),
    ];
    if let Some(when) = when {
        pairs.push(("when".to_owned(), Yaml::str(when)));
    }
    Yaml::Map(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAY: &str = "\
---
- name: web
  hosts: web01.example.com
  tasks:
    - name: nginx_pkg
      ansible.builtin.package:
        name: nginx
        state: present
    - name: nginx_conf
      ansible.builtin.copy:
        content: server {}
        dest: /etc/nginx/nginx.conf
    - name: nginx_svc
      ansible.builtin.service:
        name: nginx
        state: started
      notify:
        - restart nginx_svc
";

    fn invert(text: &str) -> (String, Vec<Kept>) {
        destroy_playbook(text).expect("the play inverts")
    }

    #[test]
    fn tasks_are_inverted_in_reverse_order() {
        let (yaml, kept) = invert(PLAY);
        assert!(kept.is_empty());
        // The service is stopped before the copy it notified is removed, and
        // that before the package is.
        let service = yaml.find("ansible.builtin.service").unwrap();
        let file = yaml.find("ansible.builtin.file").unwrap();
        let package = yaml.find("ansible.builtin.package").unwrap();
        assert!(service < file && file < package, "order:\n{yaml}");
        assert!(yaml.contains("state: stopped"), "{yaml}");
        assert!(yaml.contains("enabled: false"), "{yaml}");
        assert_eq!(yaml.matches("state: absent").count(), 2, "{yaml}");
        // The handler is never inverted: nothing is left to react to.
        assert!(!yaml.contains("notify"), "{yaml}");
    }

    #[test]
    fn a_module_with_no_absent_state_is_kept_with_its_resource() {
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: migrate
      ansible.builtin.command:
        cmd: /usr/local/bin/migrate
";
        let (yaml, kept) = invert(play);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].resource, "migrate");
        assert!(kept[0].reason.contains("no absent state"));
        assert!(!yaml.contains("migrate"), "{yaml}");
    }

    #[test]
    fn a_cron_job_carries_the_user_that_owns_it() {
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: nightly
      ansible.builtin.cron:
        name: nightly
        job: /usr/local/bin/backup
        user: deploy
        state: present
";
        let (yaml, kept) = invert(play);
        assert!(kept.is_empty(), "{kept:?}");
        // `cron` with `state: absent` finds the job by name and user; a job
        // for another user would stay if the user were dropped.
        assert!(yaml.contains("state: absent"), "{yaml}");
        assert!(yaml.contains("deploy"), "{yaml}");
    }

    #[test]
    fn a_cron_job_carries_the_file_it_wrote_to() {
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: nightly
      ansible.builtin.cron:
        name: nightly
        job: /usr/local/bin/backup
        cron_file: ansible_backup
        state: present
";
        let (yaml, kept) = invert(play);
        assert!(kept.is_empty(), "{kept:?}");
        // A job written to its own file is found there, not in the user
        // crontab; without `cron_file` it would stay behind.
        assert!(yaml.contains("cron_file: ansible_backup"), "{yaml}");
    }

    #[test]
    fn a_directory_is_kept_rather_than_removed_recursively() {
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: confs
      ansible.builtin.file:
        path: /etc/nginx/conf.d
        state: directory
";
        let (yaml, kept) = invert(play);
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].resource, "confs");
        assert!(kept[0].reason.contains("recursively"), "{kept:?}");
        assert!(!yaml.contains("confs"), "{yaml}");
    }

    #[test]
    fn a_download_is_removed_by_its_destination() {
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: payload
      ansible.builtin.get_url:
        url: https://example.com/payload.tar.gz
        dest: /tmp/payload.tar.gz
        checksum: sha256:deadbeef
";
        let (yaml, kept) = invert(play);
        assert!(kept.is_empty(), "{kept:?}");
        assert!(yaml.contains("ansible.builtin.file"), "{yaml}");
        assert!(yaml.contains("/tmp/payload.tar.gz"), "{yaml}");
        assert!(yaml.contains("state: absent"), "{yaml}");
    }

    #[test]
    fn a_mount_leaves_its_mount_point_but_not_its_fstab_entry() {
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: data
      ansible.posix.mount:
        path: /mnt/data
        src: /dev/sdb1
        fstype: ext4
        state: mounted
";
        let (yaml, kept) = invert(play);
        assert!(kept.is_empty(), "{kept:?}");
        // The device is unmounted and the /etc/fstab entry the resource
        // wrote is removed, but the mount point is left: `state: absent`
        // would delete it when it is an empty directory, and a path such as
        // `/srv` usually existed before Meridian.
        assert_eq!(yaml.matches("ansible.posix.mount").count(), 2, "{yaml}");
        assert!(yaml.contains("state: unmounted"), "{yaml}");
        assert!(yaml.contains("state: absent_from_fstab"), "{yaml}");
        assert!(!yaml.contains("state: absent\n"), "{yaml}");
        assert!(!yaml.contains("state: absent "), "{yaml}");
        assert_eq!(yaml.matches("/mnt/data").count(), 2, "{yaml}");
    }

    #[test]
    fn an_absent_mount_is_not_inverted_twice() {
        // A document that declares `state: absent` compiles to exactly the
        // pair this inverse writes (`transform.rs`, `mount_absent_tasks`).
        // Inverting that pair must not write it twice: the `unmounted` half
        // inverts to the pair, and the `absent_from_fstab` half made nothing
        // to remove.
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: data
      ansible.posix.mount:
        path: /mnt/data
        state: unmounted
    - name: data
      ansible.posix.mount:
        path: /mnt/data
        state: absent_from_fstab
";
        let (yaml, kept) = invert(play);
        assert!(kept.is_empty(), "{kept:?}");
        assert_eq!(yaml.matches("ansible.posix.mount").count(), 2, "{yaml}");
        assert!(yaml.contains("state: unmounted"), "{yaml}");
        assert!(yaml.contains("state: absent_from_fstab"), "{yaml}");
    }

    #[test]
    fn a_mount_carries_the_fstab_it_wrote_to() {
        // A native mount may write to a fstab of its own; `absent_from_fstab`
        // must name the same file, or it edits `/etc/fstab` and the entry the
        // resource wrote stays and comes back on reboot. Carried as a cron's
        // `cron_file` is.
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: data
      ansible.posix.mount:
        path: /mnt/data
        src: /dev/sdb1
        fstype: ext4
        fstab: /etc/fstab.d/data
        state: mounted
";
        let (yaml, kept) = invert(play);
        assert!(kept.is_empty(), "{kept:?}");
        assert_eq!(yaml.matches("ansible.posix.mount").count(), 2, "{yaml}");
        assert_eq!(yaml.matches("/etc/fstab.d/data").count(), 2, "{yaml}");
    }

    #[test]
    fn a_forced_mounts_absent_task_is_not_inverted() {
        // A document that forced the mount point away compiled to the
        // module's own `state: absent`, which took the mount, the `/etc/fstab`
        // entry and the point with it: nothing it made is left to remove.
        let play = "\
---
- name: web
  hosts: web01
  tasks:
    - name: data
      ansible.posix.mount:
        path: /mnt/data
        state: absent
";
        let (yaml, kept) = invert(play);
        assert!(kept.is_empty(), "{kept:?}");
        assert!(!yaml.contains("ansible.posix.mount"), "{yaml}");
    }
}
