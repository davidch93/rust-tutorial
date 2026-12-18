//! Counting lines, words and bytes, like `wc`.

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
            if byte.is_ascii_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                counts.words += 1;
            }
        }
    }
    Ok(counts)
}

/// Formats one output line: right-aligned numbers, then the name if there is one.
pub fn format_line(counts: Counts, name: Option<&str>) -> String {
    let mut line = format!(
        "{:>7} {:>7} {:>7}",
        counts.lines, counts.words, counts.bytes
    );
    if let Some(name) = name {
        line.push(' ');
        line.push_str(name);
    }
    line
}

/// Counts each file in `files`, or `stdin` when there are none, and writes the results to `out`.
/// A file that can't be read is reported to `err` and the others are still counted.
/// Returns the exit code: 0, or 1 if any file failed.
pub fn run(
    files: &[String],
    stdin: impl Read,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<i32> {
    if files.is_empty() {
        writeln!(out, "{}", format_line(count(stdin)?, None))?;
        return Ok(0);
    }
    let mut total = Counts::default();
    let mut code = 0;
    for name in files {
        match File::open(name).and_then(count) {
            Ok(counts) => {
                writeln!(out, "{}", format_line(counts, Some(name)))?;
                total += counts;
            }
            Err(e) => {
                writeln!(err, "wordcount: {name}: {e}")?;
                code = 1;
            }
        }
    }
    if files.len() > 1 {
        writeln!(out, "{}", format_line(total, Some("total")))?;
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

    #[test]
    fn formats_with_and_without_name() {
        let counts = Counts {
            lines: 1,
            words: 2,
            bytes: 3,
        };
        assert_eq!(format_line(counts, None), "      1       2       3");
        assert_eq!(format_line(counts, Some("f")), "      1       2       3 f");
    }

    #[test]
    fn run_reads_stdin_when_no_files() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&[], &b"a b\n"[..], &mut out, &mut err).unwrap();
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
            "/nonexistent/file".to_string(),
            good.to_string_lossy().into_owned(),
        ];
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&files, &b""[..], &mut out, &mut err).unwrap();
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
