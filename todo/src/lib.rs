//! A to-do list kept as JSON in a file.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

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
    Io(io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(id) => write!(f, "no item with id {id}"),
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
}

impl List {
    /// Loads the list from `path`. A file that doesn't exist yet is an empty list.
    pub fn load(path: &Path) -> Result<List, Error> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(Error::Json),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(List::default()),
            Err(e) => Err(Error::Io(e)),
        }
    }

    /// Writes the list to `path`.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let mut text = serde_json::to_string_pretty(self).map_err(Error::Json)?;
        text.push('\n');
        fs::write(path, text).map_err(Error::Io)
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Adds an item and returns its id, one more than the highest id so far.
    pub fn add(&mut self, title: &str) -> u64 {
        let id = self.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        self.items.push(Item {
            id,
            title: title.to_string(),
            done: false,
        });
        id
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
    let mut list = List::load(&cli.file)?;
    match &cli.command {
        Command::Add { title } => {
            let id = list.add(&title.join(" "));
            list.save(&cli.file)?;
            Ok(format!("added {id}\n"))
        }
        Command::List => Ok(list.render()),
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
        assert_eq!(list.add("a"), 1);
        assert_eq!(list.add("b"), 2);
        list.remove(1).unwrap();
        assert_eq!(list.add("c"), 3);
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
        list.add("a");
        list.done(1).unwrap();
        assert!(list.items()[0].done);
    }

    #[test]
    fn render_shows_state() {
        let mut list = List::default();
        assert_eq!(list.render(), "nothing to do\n");
        list.add("buy milk");
        list.add("walk");
        list.done(2).unwrap();
        assert_eq!(list.render(), "1 [ ] buy milk\n2 [x] walk\n");
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = std::env::temp_dir().join(format!("todo-unit-{}.json", std::process::id()));
        let mut list = List::default();
        list.add("a");
        list.save(&path).unwrap();
        let loaded = List::load(&path).unwrap();
        fs::remove_file(&path).unwrap();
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
