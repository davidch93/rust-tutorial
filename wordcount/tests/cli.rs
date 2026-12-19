use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wordcount"))
}

fn temp_file(name: &str, content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wordcount-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

#[test]
fn counts_stdin_when_no_files_are_given() {
    let mut child = bin()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"one two\nthree\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "      2       3      14\n"
    );
}

#[test]
fn counts_two_files_and_prints_a_total() {
    let a = temp_file("a.txt", "a b\n");
    let b = temp_file("b.txt", "c\n");
    let output = bin().arg(&a).arg(&b).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].starts_with("      1       2       4 "));
    assert!(lines[1].starts_with("      1       1       2 "));
    assert_eq!(lines[2], "      2       3       6 total");
}

#[test]
fn single_file_has_no_total() {
    let a = temp_file("single.txt", "a\n");
    let output = bin().arg(&a).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap().lines().count(), 1);
}

#[test]
fn unreadable_file_exits_1_but_the_others_are_counted() {
    let good = temp_file("ok.txt", "x y z\n");
    let output = bin().arg("/nonexistent/file").arg(&good).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("/nonexistent/file")
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("      1       3       6 "));
    assert!(stdout.ends_with("total\n"));
}

#[test]
fn dash_reads_stdin() {
    let mut child = bin()
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a b c\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "      1       3       6 -\n"
    );
}

#[cfg(unix)]
#[test]
fn file_name_that_is_not_utf8_does_not_panic() {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::OsStr::from_bytes(b"/nonexistent/\xff");
    let output = bin().arg(name).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn flags_pick_and_order_the_numbers() {
    let a = temp_file("flags.txt", "a b\nc\n");
    let output = bin().arg("-cl").arg(&a).output().unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .starts_with("      2       6 ")
    );
    let output = bin().arg("-w").arg("-l").arg(&a).output().unwrap();
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .starts_with("      2       3 ")
    );
}

#[test]
fn unknown_flag_is_an_error() {
    let output = bin().arg("-x").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8(output.stderr).unwrap().contains("-x"));
}

#[test]
fn double_dash_reaches_a_file_starting_with_a_dash() {
    let a = temp_file("-dashed.txt", "a\n");
    let dir = a.parent().unwrap();
    let output = bin()
        .current_dir(dir)
        .args(["-c", "--", "-dashed.txt"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "      2 -dashed.txt\n"
    );
}
