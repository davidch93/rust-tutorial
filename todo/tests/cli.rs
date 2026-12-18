use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        let dir = std::env::temp_dir().join(format!("todo-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Fixture { dir }
    }

    fn todo(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_todo"))
            .args(args)
            .current_dir(&self.dir)
            .output()
            .unwrap()
    }

    fn stdout(&self, args: &[&str]) -> String {
        let output = self.todo(args);
        assert!(output.status.success(), "{args:?} failed: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn add_list_done_remove() {
    let f = Fixture::new("flow");
    assert_eq!(f.stdout(&["list"]), "nothing to do\n");
    assert_eq!(f.stdout(&["add", "buy", "milk"]), "added 1\n");
    assert_eq!(f.stdout(&["add", "walk the dog"]), "added 2\n");
    assert_eq!(f.stdout(&["done", "1"]), "done 1\n");
    assert_eq!(f.stdout(&["list"]), "1 [x] buy milk\n2 [ ] walk the dog\n");
    assert_eq!(f.stdout(&["remove", "1"]), "removed 1\n");
    assert_eq!(f.stdout(&["list"]), "2 [ ] walk the dog\n");
    assert!(f.dir.join("todo.json").exists());
}

#[test]
fn file_flag_chooses_the_file() {
    let f = Fixture::new("file");
    f.stdout(&["--file", "other.json", "add", "x"]);
    assert!(f.dir.join("other.json").exists());
    assert!(!f.dir.join("todo.json").exists());
    assert_eq!(f.stdout(&["list", "--file", "other.json"]), "1 [ ] x\n");
}

#[test]
fn unknown_id_exits_1_with_a_message() {
    let f = Fixture::new("unknown");
    let output = f.todo(&["done", "5"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "todo: no item with id 5\n"
    );
}

#[test]
fn broken_file_exits_1() {
    let f = Fixture::new("broken");
    std::fs::write(f.dir.join("todo.json"), "oops").unwrap();
    let output = f.todo(&["list"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("invalid todo file")
    );
}

#[test]
fn bad_usage_exits_2() {
    let f = Fixture::new("usage");
    assert_eq!(f.todo(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(f.todo(&["add"]).status.code(), Some(2));
}

#[test]
fn twenty_adds_at_once_are_all_kept_with_different_ids() {
    let f = Fixture::new("parallel");
    let children: Vec<_> = (0..20)
        .map(|n| {
            Command::new(env!("CARGO_BIN_EXE_todo"))
                .args(["add", &format!("item {n}")])
                .current_dir(&f.dir)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut ids: Vec<String> = children
        .into_iter()
        .map(|c| {
            let output = c.wait_with_output().unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        })
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 20);
    assert_eq!(f.stdout(&["list"]).lines().count(), 20);
}

#[test]
fn ids_are_not_used_again_after_removing_the_highest() {
    let f = Fixture::new("reuse");
    f.stdout(&["add", "a"]);
    f.stdout(&["add", "b"]);
    f.stdout(&["remove", "2"]);
    assert_eq!(f.stdout(&["add", "c"]), "added 3\n");
}

#[test]
fn a_file_from_the_old_version_keeps_its_items() {
    let f = Fixture::new("old");
    std::fs::write(
        f.dir.join("todo.json"),
        r#"[{"id":7,"title":"old","done":true}]"#,
    )
    .unwrap();
    assert_eq!(f.stdout(&["add", "new"]), "added 8\n");
    assert_eq!(f.stdout(&["list"]), "7 [x] old\n8 [ ] new\n");
}

#[cfg(unix)]
#[test]
fn symlink_and_permissions_are_kept() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new("link");
    let real = f.dir.join("real.json");
    std::fs::write(&real, "[]").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&real, f.dir.join("link.json")).unwrap();
    f.stdout(&["--file", "link.json", "add", "x"]);
    assert!(
        std::fs::symlink_metadata(f.dir.join("link.json"))
            .unwrap()
            .is_symlink()
    );
    let mode = std::fs::metadata(&real).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(std::fs::read_to_string(&real).unwrap().contains("\"x\""));
}

#[cfg(unix)]
#[test]
fn relative_and_dangling_links_are_followed() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new("rel");
    std::fs::create_dir_all(f.dir.join("data")).unwrap();
    std::fs::create_dir_all(f.dir.join("links")).unwrap();
    // A relative link in another directory, to a file that doesn't exist yet.
    symlink("../data/real.json", f.dir.join("links/link.json")).unwrap();
    assert_eq!(
        f.stdout(&["--file", "links/link.json", "add", "x"]),
        "added 1\n"
    );
    assert!(
        std::fs::symlink_metadata(f.dir.join("links/link.json"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(f.stdout(&["--file", "data/real.json", "list"]), "1 [ ] x\n");
    assert!(f.dir.join("data/real.json.lock").exists());
    assert!(f.dir.join("data/real.json.next").exists());
}

#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_written_stays_as_it_is() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new("readonly");
    f.stdout(&["add", "a"]);
    let path = f.dir.join("todo.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    let output = f.todo(&["add", "b"]);
    if output.status.success() {
        // Running as a user that can write anything, such as root: nothing to check.
        return;
    }
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn list_does_not_wait_for_the_lock() {
    let f = Fixture::new("nowait");
    f.stdout(&["add", "a"]);
    let lock = std::fs::File::options()
        .write(true)
        .open(f.dir.join("todo.json.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_todo"))
        .arg("list")
        .current_dir(&f.dir)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut finished = false;
    for _ in 0..100 {
        if child.try_wait().unwrap().is_some() {
            finished = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if !finished {
        child.kill().unwrap();
    }
    child.wait().unwrap();
    assert!(finished, "list waited for the lock");
}

#[test]
fn a_broken_next_id_does_not_stop_list() {
    let f = Fixture::new("badnext");
    f.stdout(&["add", "a"]);
    std::fs::write(f.dir.join("todo.json.next"), "oops").unwrap();
    assert_eq!(f.stdout(&["list"]), "1 [ ] a\n");
    assert_eq!(f.todo(&["add", "b"]).status.code(), Some(1));
}

#[test]
fn unknown_id_in_a_missing_directory_says_so() {
    let f = Fixture::new("nodir");
    let output = f.todo(&["--file", "missing/todo.json", "done", "5"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "todo: no item with id 5\n"
    );
}
