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
