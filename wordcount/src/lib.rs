//! Counting lines, words and bytes, like `wc`.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::AddAssign;

/// Lines, words and bytes of some text.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub lines: u64,
    pub words: u64,
    pub bytes: u64,
}

impl AddAssign for Counts {
    fn add_assign(&mut self, other: Counts) {
        self.lines += other.lines;
        self.words += other.words;
        self.bytes += other.bytes;
    }
}

/// Counts everything `reader` yields. Lines are newline bytes, words are runs of non-whitespace bytes.
pub fn count(mut reader: impl Read) -> io::Result<Counts> {
    let mut counts = Counts::default();
    let mut in_word = false;
    let mut buf = [0u8; 8192];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        counts.bytes += n as u64;
        for &byte in &buf[..n] {
            if byte == b'\n' {
                counts.lines += 1;
            }
            // Like wc: space, tab, newline, vertical tab, form feed and carriage return.
            if matches!(byte, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r') {
                in_word = false;
            } else if !in_word {
                in_word = true;
                counts.words += 1;
            }
        }
    }
    Ok(counts)
}

/// Which numbers to print. Always printed in the order lines, words, bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub lines: bool,
    pub words: bool,
    pub bytes: bool,
}

impl Default for Selection {
    /// Without any flag, everything is printed.
    fn default() -> Self {
        Selection {
            lines: true,
            words: true,
            bytes: true,
        }
    }
}

/// Splits the command line into the selected counts and the file names.
/// `-l`, `-w` and `-c` can be combined (`-lw`), `--` ends the flags, and `-` alone is a file name (stdin).
pub fn parse_args(args: &[OsString]) -> Result<(Selection, Vec<OsString>), String> {
    let none = Selection {
        lines: false,
        words: false,
        bytes: false,
    };
    let mut selection = none;
    let mut files = Vec::new();
    let mut flags_done = false;
    for arg in args {
        let bytes = arg.as_encoded_bytes();
        if flags_done || bytes.len() < 2 || bytes[0] != b'-' {
            files.push(arg.clone());
        } else if bytes == b"--" {
            flags_done = true;
        } else {
            for &flag in &bytes[1..] {
                match flag {
                    b'l' => selection.lines = true,
                    b'w' => selection.words = true,
                    b'c' => selection.bytes = true,
                    _ => return Err(format!("unknown option: {}", arg.to_string_lossy())),
                }
            }
        }
    }
    if selection == none {
        selection = Selection::default();
    }
    Ok((selection, files))
}

/// Formats one output line: the selected right-aligned numbers, then the name if there is one.
pub fn format_line(counts: Counts, selection: Selection, name: Option<&str>) -> String {
    let mut columns = Vec::new();
    if selection.lines {
        columns.push(format!("{:>7}", counts.lines));
    }
    if selection.words {
        columns.push(format!("{:>7}", counts.words));
    }
    if selection.bytes {
        columns.push(format!("{:>7}", counts.bytes));
    }
    let mut line = columns.join(" ");
    if let Some(name) = name {
        line.push(' ');
        line.push_str(name);
    }
    line
}

/// Counts each file in `files`, or `stdin` when there are none or the name is `-`, and writes the results to `out`.
/// A file that can't be read is reported to `err` and the others are still counted.
/// Returns the exit code: 0, or 1 if any file failed.
pub fn run(
    selection: Selection,
    files: &[OsString],
    mut stdin: impl Read,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<i32> {
    if files.is_empty() {
        writeln!(out, "{}", format_line(count(&mut stdin)?, selection, None))?;
        return Ok(0);
    }
    let mut total = Counts::default();
    let mut code = 0;
    for name in files {
        let shown = name.to_string_lossy();
        let result = if name == OsStr::new("-") {
            count(&mut stdin)
        } else {
            File::open(name).and_then(count)
        };
        match result {
            Ok(counts) => {
                writeln!(out, "{}", format_line(counts, selection, Some(&shown)))?;
                total += counts;
            }
            Err(e) => {
                writeln!(err, "wordcount: {shown}: {e}")?;
                code = 1;
            }
        }
    }
    if files.len() > 1 {
        writeln!(out, "{}", format_line(total, selection, Some("total")))?;
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_empty_input() {
        assert_eq!(count(&b""[..]).unwrap(), Counts::default());
    }

    #[test]
    fn counts_lines_words_and_bytes() {
        let counts = count(&b"hello world\nsecond  line\n"[..]).unwrap();
        assert_eq!(
            counts,
            Counts {
                lines: 2,
                words: 4,
                bytes: 25
            }
        );
    }

    #[test]
    fn vertical_tab_and_form_feed_break_words() {
        assert_eq!(count(&b"a\x0Bb\x0Cc"[..]).unwrap().words, 3);
    }

    #[test]
    fn dash_reads_stdin() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            Selection::default(),
            &[OsString::from("-")],
            &b"a b\n"[..],
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "      1       2       4 -\n"
        );
    }

    #[test]
    fn last_line_without_newline_has_words_but_no_line() {
        let counts = count(&b"one two"[..]).unwrap();
        assert_eq!(
            counts,
            Counts {
                lines: 0,
                words: 2,
                bytes: 7
            }
        );
    }

    #[test]
    fn words_across_buffer_boundary_count_once() {
        let text = "a".repeat(20_000);
        assert_eq!(count(text.as_bytes()).unwrap().words, 1);
    }

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn no_flag_selects_everything() {
        let (selection, files) = parse_args(&args(&["a"])).unwrap();
        assert_eq!(selection, Selection::default());
        assert_eq!(files, args(&["a"]));
    }

    #[test]
    fn flags_can_be_combined_and_repeated() {
        let (selection, _) = parse_args(&args(&["-cl", "-l"])).unwrap();
        assert_eq!(
            selection,
            Selection {
                lines: true,
                words: false,
                bytes: true
            }
        );
    }

    #[test]
    fn dash_and_after_double_dash_are_files() {
        let (selection, files) = parse_args(&args(&["-w", "-", "--", "-l"])).unwrap();
        assert!(selection.words && !selection.lines);
        assert_eq!(files, args(&["-", "-l"]));
    }

    #[test]
    fn unknown_flag_is_an_error() {
        assert!(parse_args(&args(&["-lx"])).is_err());
        assert!(parse_args(&args(&["--lines"])).is_err());
    }

    #[test]
    fn selection_keeps_the_order_lines_words_bytes() {
        let counts = Counts {
            lines: 1,
            words: 2,
            bytes: 3,
        };
        let selection = parse_args(&args(&["-cl"])).unwrap().0;
        assert_eq!(format_line(counts, selection, None), "      1       3");
    }

    #[test]
    fn formats_with_and_without_name() {
        let counts = Counts {
            lines: 1,
            words: 2,
            bytes: 3,
        };
        assert_eq!(
            format_line(counts, Selection::default(), None),
            "      1       2       3"
        );
        assert_eq!(
            format_line(counts, Selection::default(), Some("f")),
            "      1       2       3 f"
        );
    }

    #[test]
    fn run_reads_stdin_when_no_files() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(Selection::default(), &[], &b"a b\n"[..], &mut out, &mut err).unwrap();
        assert_eq!(code, 0);
        assert_eq!(String::from_utf8(out).unwrap(), "      1       2       4\n");
        assert!(err.is_empty());
    }

    #[test]
    fn run_reports_missing_file_and_counts_the_rest() {
        let dir = std::env::temp_dir().join(format!("wordcount-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.txt");
        std::fs::write(&good, "x y\n").unwrap();
        let files = vec![
            OsString::from("/nonexistent/file"),
            good.clone().into_os_string(),
        ];
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(Selection::default(), &files, &b""[..], &mut out, &mut err).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(code, 1);
        assert!(
            String::from_utf8(err)
                .unwrap()
                .starts_with("wordcount: /nonexistent/file: ")
        );
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("      1       2       4 ")
        );
    }
}
