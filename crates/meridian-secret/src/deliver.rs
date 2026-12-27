//! Handing a secret to a tool that can only read a file.
//!
//! The first choice is always the tool's standard input or a pipe, which
//! needs nothing from this module: `secret.expose(|bytes| pipe.write_all(bytes))`.
//! A [`SecretFile`] is for the tools that have no such way in. It is written
//! once, here, so that its mode, its directory, its wiping and its removal
//! are not rewritten, slightly differently, by every plugin.

use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{sys, SecretValue};

/// The prefix of every directory this module makes, followed by the id of
/// the process that made it.
const PREFIX: &str = "meridian-secrets-";

/// A file holding secret material for one run of one tool.
///
/// It lives in a directory only the user can enter, on a filesystem held in
/// memory where the system has one, and it can be read only by the user.
/// When it is dropped it is overwritten, removed, and its directory with it.
#[derive(Debug)]
pub struct SecretFile {
    dir: PathBuf,
    path: PathBuf,
    in_memory: bool,
}

/// Where a secret file's directory can go, best first, with whether the
/// place is held in memory.
fn candidates() -> Vec<(PathBuf, bool)> {
    let mut found = Vec::new();
    if cfg!(unix) {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
            found.push((PathBuf::from(runtime), true));
        }
        found.push((PathBuf::from(format!("/run/user/{}", sys::user_id())), true));
        found.push((PathBuf::from("/dev/shm"), true));
    }
    found.push((std::env::temp_dir(), false));
    found
}

/// Sixteen random bytes as hex, for a name that cannot be guessed.
fn random_name() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    {
        use std::io::Read;
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    }
    #[cfg(not(unix))]
    {
        // Not a secret: only a name that will not collide. The directory is
        // still created exclusively.
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        for chunk in bytes.chunks_mut(8) {
            let n = RandomState::new().build_hasher().finish().to_le_bytes();
            chunk.copy_from_slice(&n[..chunk.len()]);
        }
    }
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    // Only Unix has a mode to set on it.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    // `create_new` refuses a path that already exists, a symlink included,
    // so nothing planted there beforehand is ever written through.
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

impl SecretFile {
    /// Writes `parts` one after another into a new private file named
    /// `name`. A part is literal text or a secret, so that a file with a
    /// secret inside it (a variables file, a kubeconfig) is put together in
    /// the file and nowhere else.
    pub fn create(name: &str, parts: &[Part<'_>]) -> std::io::Result<SecretFile> {
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a secret file's name is a file name, not a path",
            ));
        }
        let unique = format!("{PREFIX}{}-{}", std::process::id(), random_name()?);
        let mut last_error = None;
        for (root, in_memory) in candidates() {
            if !root.is_dir() {
                continue;
            }
            let dir = root.join(&unique);
            match private_dir(&dir) {
                Ok(()) => {}
                Err(e) => {
                    last_error = Some(e);
                    continue;
                }
            }
            // From here the guard removes whatever was made, on any path out.
            let file = SecretFile {
                path: dir.join(name),
                dir,
                in_memory,
            };
            let mut handle = private_file(&file.path)?;
            write_parts(&mut handle, parts)?;
            handle.flush()?;
            return Ok(file);
        }
        Err(last_error.unwrap_or_else(|| {
            std::io::Error::other(
                "there is nowhere to write a secret file: no temporary directory exists",
            )
        }))
    }

    /// The file's path, to give to the tool.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory the file is in: made for it, enterable by the user
    /// alone, and removed with it.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Writes `text`, which holds no secret, into a second file called
    /// `name` beside the first, with the same protection, and returns its
    /// path. It is for a tool that reads the secret file only through
    /// another: a `hiera.yaml` naming its data directory, a pillar top file.
    /// It is removed with the directory.
    pub fn beside(&self, name: &str, text: &str) -> std::io::Result<PathBuf> {
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a file beside a secret file has a file name, not a path",
            ));
        }
        let path = self.dir.join(name);
        let mut handle = private_file(&path)?;
        handle.write_all(text.as_bytes())?;
        handle.flush()?;
        Ok(path)
    }

    /// Whether the file is on a filesystem held in memory. When it is not,
    /// the secret touched a disk for the length of the run, which is worth
    /// telling the user.
    pub fn in_memory(&self) -> bool {
        self.in_memory
    }
}

/// One piece of a [`SecretFile`], or of a [`SecretValue`] put together
/// with [`SecretValue::from_parts`].
#[derive(Debug)]
pub enum Part<'a> {
    Text(&'a str),
    /// The secret's bytes as they are.
    Secret(&'a SecretValue),
    /// The secret as the inside of a JSON string: escaped, between the
    /// quotes the text around it supplies. For a variables file a tool reads
    /// as JSON. A secret that is not text (not UTF-8) cannot be one and is
    /// refused.
    JsonString(&'a SecretValue),
    /// The secret as the inside of a single-quoted word of a POSIX shell:
    /// every `'` becomes `'\''`, and nothing else means anything to the
    /// shell. For a script that pipes the value into a tool with the
    /// shell's own `printf`, which is a builtin and so puts it on no
    /// process's command line.
    ShellSingleQuoted(&'a SecretValue),
    /// The secret as the inside of a double-quoted value of a Compose `.env`
    /// file: `\`, `"`, a line break and a tab escaped as in JSON, and `$`
    /// doubled so Compose does not take it for a variable of its own. A
    /// secret that is not text is refused.
    DotenvString(&'a SecretValue),
}

/// Writes `parts` one after another to `out`, each secret straight from
/// protected memory.
pub(crate) fn write_parts(out: &mut impl Write, parts: &[Part<'_>]) -> std::io::Result<()> {
    for part in parts {
        match part {
            Part::Text(text) => out.write_all(text.as_bytes())?,
            Part::Secret(secret) => secret.expose(|bytes| out.write_all(bytes))?,
            Part::JsonString(secret) => secret.expose(|bytes| write_json_string(out, bytes))?,
            Part::ShellSingleQuoted(secret) => {
                secret.expose(|bytes| write_escaped(out, bytes, shell_escape))?
            }
            Part::DotenvString(secret) => {
                secret.expose(|bytes| write_escaped(out, bytes, dotenv_escape))?
            }
        }
    }
    Ok(())
}

/// How many bytes `parts` take once written, counted without keeping any.
pub(crate) fn parts_len(parts: &[Part<'_>]) -> std::io::Result<usize> {
    let mut counter = Counter(0);
    write_parts(&mut counter, parts)?;
    Ok(counter.0)
}

/// A writer that counts and keeps nothing.
struct Counter(usize);

impl Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn shell_escape(byte: u8) -> Option<&'static [u8]> {
    match byte {
        b'\'' => Some(b"'\\''"),
        _ => None,
    }
}

fn dotenv_escape(byte: u8) -> Option<&'static [u8]> {
    match byte {
        b'"' => Some(b"\\\""),
        b'\\' => Some(b"\\\\"),
        b'\n' => Some(b"\\n"),
        b'\r' => Some(b"\\r"),
        b'\t' => Some(b"\\t"),
        b'$' => Some(b"$$"),
        _ => None,
    }
}

/// Writes `bytes` with every byte `escape` names replaced by what it gives,
/// in runs, so a long secret is not one write per byte. The bytes are
/// written as they are, so this is for escapes that leave every other byte
/// alone; the value must be text, as the files these go into are.
fn write_escaped(
    out: &mut impl Write,
    bytes: &[u8],
    escape: fn(u8) -> Option<&'static [u8]>,
) -> std::io::Result<()> {
    if std::str::from_utf8(bytes).is_err() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the secret is not text, so it cannot be written into a text file",
        ));
    }
    let mut plain = 0;
    for (at, byte) in bytes.iter().enumerate() {
        if let Some(escaped) = escape(*byte) {
            out.write_all(&bytes[plain..at])?;
            out.write_all(escaped)?;
            plain = at + 1;
        }
    }
    out.write_all(&bytes[plain..])
}

/// Writes `bytes` escaped as JSON requires inside a string, straight to the
/// file, so no escaped copy of the secret is made in memory.
fn write_json_string(out: &mut impl Write, bytes: &[u8]) -> std::io::Result<()> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the secret is not text, so it cannot be written as a JSON string",
        )
    })?;
    // Runs of text that need no escaping are written in one piece, so a
    // long secret is not one write per character.
    let mut plain = 0;
    for (at, c) in text.char_indices() {
        let escaped: Option<std::borrow::Cow<'static, [u8]>> = match c {
            '"' => Some(b"\\\"".as_slice().into()),
            '\\' => Some(b"\\\\".as_slice().into()),
            '\n' => Some(b"\\n".as_slice().into()),
            '\r' => Some(b"\\r".as_slice().into()),
            '\t' => Some(b"\\t".as_slice().into()),
            // Below space, and the characters YAML does not allow raw, so
            // the string reads back the same in a YAML file (ansible's
            // extra-vars file is one). Each is a valid JSON escape too.
            c if (c as u32) < 0x20 || matches!(c as u32, 0x7f..=0x9f | 0xfffe | 0xffff) => {
                Some(format!("\\u{:04x}", c as u32).into_bytes().into())
            }
            _ => None,
        };
        if let Some(escaped) = escaped {
            out.write_all(&bytes[plain..at])?;
            out.write_all(&escaped)?;
            plain = at + c.len_utf8();
        }
    }
    out.write_all(&bytes[plain..])?;
    Ok(())
}

/// Overwrites a file's contents with zeroes, as far as the filesystem lets
/// a write land on the same blocks.
fn overwrite(path: &Path) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let zeroes = [0u8; 4096];
    let mut left = len;
    while left > 0 {
        let n = usize::try_from(left)
            .unwrap_or(usize::MAX)
            .min(zeroes.len());
        file.write_all(&zeroes[..n])?;
        left -= n as u64;
    }
    file.sync_all()
}

fn remove(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            // Never follow a link out of the directory.
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                let _ = overwrite(&path);
            }
            let _ = fs::remove_file(&path);
        }
    }
    let _ = fs::remove_dir(dir);
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        remove(&self.dir);
    }
}

/// Removes what an earlier run left behind when it was killed before it
/// could clean up: every secret directory of this user whose process no
/// longer exists. Returns how many were removed.
pub fn sweep_stale() -> usize {
    let mut removed = 0;
    for (root, _) in candidates() {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)) else {
                continue;
            };
            let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<u32>().ok()) else {
                continue;
            };
            if pid == std::process::id() || sys::process_exists(pid) {
                continue;
            }
            // Only a real directory that this user owns outright.
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.is_dir() || !owned_by_user(&meta) {
                continue;
            }
            remove(&entry.path());
            removed += 1;
        }
    }
    removed
}

#[cfg(unix)]
fn owned_by_user(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == sys::user_id()
}

#[cfg(not(unix))]
fn owned_by_user(_meta: &fs::Metadata) -> bool {
    true
}
