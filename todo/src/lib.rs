//! A to-do list kept as JSON in a file.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};

/// One thing to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    pub title: String,
    pub done: bool,
}

/// What can go wrong.
#[derive(Debug)]
pub enum Error {
    NotFound(u64),
    OutOfIds,
    Io(io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(id) => write!(f, "no item with id {id}"),
            Error::OutOfIds => write!(f, "no ids left"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Json(e) => write!(f, "invalid todo file: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// The list of items.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct List {
    items: Vec<Item>,
    /// The next id to give out. It is kept in a side file, so an id is never used twice.
    #[serde(skip)]
    next_id: u64,
}

/// `path` with `suffix` added to its file name.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Follows symbolic links, also dangling ones, so that we replace what a link points to and not the link.
fn resolve(path: &Path) -> PathBuf {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        match fs::read_link(&path) {
            Ok(target) => path = path.parent().unwrap_or(Path::new("")).join(target),
            Err(_) => break,
        }
    }
    path
}

/// Replaces the file at `path` in one step: it is either the old content or the new one, whole.
/// The caller holds the lock, so a temporary file that is already there is left over from a crash.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let path = resolve(path);
    let meta = fs::metadata(&path).ok();
    if meta.as_ref().is_some_and(|m| m.permissions().readonly()) {
        // A rename would get past a file that can't be written, so say no like a plain write does.
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let temp = sibling(&path, &format!(".tmp{}", std::process::id()));
    let result = (|| {
        match fs::remove_file(&temp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        if let Some(meta) = &meta {
            file.set_permissions(meta.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Holds the lock of a list file until it is dropped. Commands that change the list take it.
pub struct Lock {
    _file: Option<File>,
}

impl Lock {
    /// Waits until no other command holds the lock of the list at `path`.
    pub fn acquire(path: &Path) -> Result<Lock, Error> {
        let path = resolve(path);
        let lock_path = sibling(&path, ".lock");
        let created = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path);
        let file = match created {
            Ok(file) => {
                // Whoever may change the list may take the lock.
                if let Ok(meta) = fs::metadata(&path) {
                    let _ = file.set_permissions(meta.permissions());
                }
                file
            }
            // No directory: the command will report what is wrong with the file itself.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Lock { _file: None }),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => OpenOptions::new()
                .write(true)
                .open(&lock_path)
                .or_else(|_| File::open(&lock_path))
                .map_err(Error::Io)?,
            Err(e) => return Err(Error::Io(e)),
        };
        file.lock().map_err(Error::Io)?;
        Ok(Lock { _file: Some(file) })
    }
}

impl List {
    /// Loads the list from `path`. A file that doesn't exist yet is an empty list.
    pub fn load(path: &Path) -> Result<List, Error> {
        let mut list = List::read(path)?;
        match fs::read_to_string(sibling(&resolve(path), ".next")) {
            Ok(text) => match text.trim().parse::<u64>() {
                Ok(saved) => list.next_id = list.next_id.max(saved),
                Err(_) => {
                    return Err(Error::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid next id in {}.next", path.display()),
                    )));
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Io(e)),
        }
        Ok(list)
    }

    /// Reads the items only, which is all that showing the list needs.
    fn read(path: &Path) -> Result<List, Error> {
        let mut list: List = match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(Error::Json)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => List::default(),
            Err(e) => return Err(Error::Io(e)),
        };
        let highest = list.items.iter().map(|i| i.id).max().unwrap_or(0);
        list.next_id = highest.saturating_add(1);
        Ok(list)
    }

    /// Writes the list to `path`, whole or not at all. The next id goes first, so it is never behind the list.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let mut text = serde_json::to_string_pretty(self).map_err(Error::Json)?;
        text.push('\n');
        write_atomic(
            &sibling(&resolve(path), ".next"),
            &format!("{}\n", self.next_id),
        )
        .map_err(Error::Io)?;
        write_atomic(path, &text).map_err(Error::Io)
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Adds an item and returns its id, which no item has had before. `u64::MAX` is never given out.
    pub fn add(&mut self, title: &str) -> Result<u64, Error> {
        let id = self.next_id.max(1);
        if id == u64::MAX {
            return Err(Error::OutOfIds);
        }
        self.next_id = id + 1;
        self.items.push(Item {
            id,
            title: title.to_string(),
            done: false,
        });
        Ok(id)
    }

    /// Marks an item as done.
    pub fn done(&mut self, id: u64) -> Result<(), Error> {
        let item = self
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or(Error::NotFound(id))?;
        item.done = true;
        Ok(())
    }

    /// Removes an item.
    pub fn remove(&mut self, id: u64) -> Result<(), Error> {
        let index = self
            .items
            .iter()
            .position(|i| i.id == id)
            .ok_or(Error::NotFound(id))?;
        self.items.remove(index);
        Ok(())
    }

    /// One line per item, like `1 [x] buy milk`, or a note when the list is empty.
    pub fn render(&self) -> String {
        if self.items.is_empty() {
            return "nothing to do\n".to_string();
        }
        self.items
            .iter()
            .map(|i| {
                format!(
                    "{} [{}] {}\n",
                    i.id,
                    if i.done { 'x' } else { ' ' },
                    i.title
                )
            })
            .collect()
    }
}

/// A to-do list on the command line.
#[derive(Debug, Parser)]
#[command(name = "todo", version)]
pub struct Cli {
    /// File that keeps the list.
    #[arg(long, default_value = "todo.json", global = true)]
    pub file: std::path::PathBuf,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Add an item.
    Add {
        /// What to do.
        #[arg(required = true)]
        title: Vec<String>,
    },
    /// Show all items.
    List,
    /// Mark an item as done.
    Done { id: u64 },
    /// Remove an item.
    Remove { id: u64 },
}

/// Runs a command against the file and returns what to print.
pub fn run(cli: &Cli) -> Result<String, Error> {
    if let Command::List = cli.command {
        // Saves replace the file whole, so reading needs no lock.
        return Ok(List::read(&cli.file)?.render());
    }
    let _lock = Lock::acquire(&cli.file)?;
    let mut list = List::load(&cli.file)?;
    match &cli.command {
        Command::Add { title } => {
            let id = list.add(&title.join(" "))?;
            list.save(&cli.file)?;
            Ok(format!("added {id}\n"))
        }
        Command::List => unreachable!("handled above"),
        Command::Done { id } => {
            list.done(*id)?;
            list.save(&cli.file)?;
            Ok(format!("done {id}\n"))
        }
        Command::Remove { id } => {
            list.remove(*id)?;
            list.save(&cli.file)?;
            Ok(format!("removed {id}\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_grow_and_are_not_reused_after_remove_of_a_lower_id() {
        let mut list = List::default();
        assert_eq!(list.add("a").unwrap(), 1);
        assert_eq!(list.add("b").unwrap(), 2);
        list.remove(1).unwrap();
        assert_eq!(list.add("c").unwrap(), 3);
    }

    #[test]
    fn a_failed_save_keeps_the_old_list() {
        let path = std::env::temp_dir().join(format!("todo-fail-{}.json", std::process::id()));
        let mut list = List::default();
        list.add("a").unwrap();
        list.save(&path).unwrap();
        let before = fs::read_to_string(&path).unwrap();
        // The temporary file can't be made, so the save has to fail without touching the list.
        let temp = sibling(&path, &format!(".tmp{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        list.add("b").unwrap();
        let result = list.save(&path);
        let after = fs::read_to_string(&path).unwrap();
        fs::remove_dir(&temp).unwrap();
        fs::remove_file(&path).unwrap();
        fs::remove_file(sibling(&path, ".next")).unwrap();
        assert!(result.is_err());
        assert_eq!(before, after);
    }

    #[test]
    fn the_last_id_is_not_given_out() {
        let path = std::env::temp_dir().join(format!("todo-max-{}.json", std::process::id()));
        fs::write(
            &path,
            format!(r#"[{{"id":{},"title":"a","done":false}}]"#, u64::MAX),
        )
        .unwrap();
        let mut list = List::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(matches!(list.add("b"), Err(Error::OutOfIds)));
    }

    #[test]
    fn done_and_remove_fail_for_unknown_ids() {
        let mut list = List::default();
        assert!(matches!(list.done(7), Err(Error::NotFound(7))));
        assert!(matches!(list.remove(7), Err(Error::NotFound(7))));
    }

    #[test]
    fn done_marks_the_item() {
        let mut list = List::default();
        list.add("a").unwrap();
        list.done(1).unwrap();
        assert!(list.items()[0].done);
    }

    #[test]
    fn render_shows_state() {
        let mut list = List::default();
        assert_eq!(list.render(), "nothing to do\n");
        list.add("buy milk").unwrap();
        list.add("walk").unwrap();
        list.done(2).unwrap();
        assert_eq!(list.render(), "1 [ ] buy milk\n2 [x] walk\n");
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = std::env::temp_dir().join(format!("todo-unit-{}.json", std::process::id()));
        let mut list = List::default();
        list.add("a").unwrap();
        list.save(&path).unwrap();
        let loaded = List::load(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::remove_file(sibling(&path, ".next")).unwrap();
        assert_eq!(loaded, list);
    }

    #[test]
    fn missing_file_is_an_empty_list() {
        let list = List::load(Path::new("/nonexistent/todo.json")).unwrap();
        assert!(list.items().is_empty());
    }

    #[test]
    fn invalid_json_is_an_error() {
        let path = std::env::temp_dir().join(format!("todo-bad-{}.json", std::process::id()));
        fs::write(&path, "not json").unwrap();
        let result = List::load(&path);
        fs::remove_file(&path).unwrap();
        assert!(matches!(result, Err(Error::Json(_))));
    }
}
