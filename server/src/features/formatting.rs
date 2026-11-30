//! `textDocument/formatting` and `textDocument/rangeFormatting` of Python files, by the
//! formatter of the project: `ruff format`, else `black`, which read their configuration
//! (`pyproject.toml`...) from the path of the file. They are looked for on the `PATH`, then as
//! modules of the configured interpreter when it runs on this machine (never in a container: a
//! request does not start one). The result is one edit, on the lines that changed.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use lsp_types::{DocumentFormattingParams, DocumentRangeFormattingParams, MessageType, Position, Range, TextEdit};
use ruff_source_file::PositionEncoding;
use tracing::warn;

use crate::core::file_mgr::FileMgr;
use crate::threads::SessionInfo;

/// A formatter that does not answer in this time is stopped.
const TIMEOUT: Duration = Duration::from_secs(20);

pub struct FormattingFeature;

/// What a formatter gave.
enum Outcome {
    Formatted(String),
    /// Not installed: the next one is tried.
    Missing,
    /// It ran and refused (a syntax error...): its message.
    Failed(String),
}

impl FormattingFeature {
    pub fn document(session: &mut SessionInfo, params: DocumentFormattingParams) -> Option<Vec<TextEdit>> {
        Self::format(session, &params.text_document.uri, None)
    }

    pub fn range(session: &mut SessionInfo, params: DocumentRangeFormattingParams) -> Option<Vec<TextEdit>> {
        Self::format(session, &params.text_document.uri, Some(params.range))
    }

    pub fn is_formatted(path: &str) -> bool {
        path.ends_with(".py") || path.ends_with(".pyi")
    }

    fn format(session: &mut SessionInfo, uri: &lsp_types::Uri, range: Option<Range>) -> Option<Vec<TextEdit>> {
        let path = FileMgr::uri2pathname(uri.as_str());
        if !Self::is_formatted(&path) {
            return None;
        }
        let text = match session.file_mgr().get_file_info(&path) {
            Some(info) if session.file_mgr()[info].opened => session.file_mgr()[info].text_document()?.contents().to_string(),
            _ => std::fs::read_to_string(&path).ok()?,
        };
        let encoding = session.sync_odoo.encoding;
        let mut failures = vec![];
        for formatter in Self::formatters(session) {
            let mut command = formatter.clone();
            command.extend(Self::arguments(&command, &path, range.map(|r| Self::char_range(&text, r, encoding))));
            match Self::run(&command, &path, &text) {
                Outcome::Formatted(formatted) => return Some(Self::edits(&text, &formatted, encoding)),
                Outcome::Missing => continue,
                Outcome::Failed(message) => {
                    failures.push(format!("{}: {}", command.join(" "), message.trim()));
                    break;
                },
            }
        }
        let message = if failures.is_empty() {
            "Formatting needs ruff or black, on the PATH or installed for the configured Python".to_string()
        } else {
            format!("Formatting failed: {}", failures.join("; "))
        };
        session.log_message(MessageType::WARNING, message.clone());
        warn!("{}", message);
        None
    }

    /// The commands tried, in order (their arguments added by `arguments`).
    fn formatters(session: &SessionInfo) -> Vec<Vec<String>> {
        let mut formatters = vec![vec!["ruff".to_string(), "format".to_string()]];
        let python = session.sync_odoo.config.python_command();
        // an interpreter of this machine: not `docker exec ...`, nor a path inside a container
        let local_python = python.len() == 1 && session.sync_odoo.config.path_mappings().is_empty();
        if local_python {
            formatters.push(vec![python[0].clone(), "-m".to_string(), "ruff".to_string(), "format".to_string()]);
        }
        formatters.push(vec!["black".to_string()]);
        if local_python {
            formatters.push(vec![python[0].clone(), "-m".to_string(), "black".to_string()]);
        }
        formatters
    }

    fn is_ruff(command: &[String]) -> bool {
        command.iter().any(|word| word == "ruff")
    }

    /// The arguments to read the file from stdin, write it to stdout, format the range only.
    /// `range`: 1-based lines and columns in characters, the end excluded.
    fn arguments(command: &[String], path: &str, range: Option<((usize, usize), (usize, usize))>) -> Vec<String> {
        let mut arguments = vec!["--stdin-filename".to_string(), path.to_string()];
        // black writes "All done!" to stderr without it; ruff would hide its errors with it
        if !Self::is_ruff(command) {
            arguments.push("--quiet".to_string());
        }
        if let Some(((start_line, start_column), (end_line, end_column))) = range {
            if Self::is_ruff(command) {
                arguments.push(format!("--range={start_line}:{start_column}-{end_line}:{end_column}"));
            } else {
                // whole lines: a range ending at the start of a line does not cover that line
                let end_line = if end_column == 1 && end_line > start_line { end_line - 1 } else { end_line };
                arguments.push(format!("--line-ranges={start_line}-{end_line}"));
            }
        }
        arguments.push("-".to_string());
        arguments
    }

    /// The range in 1-based lines and character columns, from positions in the encoding of the client.
    fn char_range(text: &str, range: Range, encoding: PositionEncoding) -> ((usize, usize), (usize, usize)) {
        let place = |position: Position| {
            let line = text.split('\n').nth(position.line as usize).unwrap_or("");
            let mut units = 0usize;
            let mut characters = 0usize;
            for c in line.chars() {
                if units >= position.character as usize {
                    break;
                }
                units += match encoding {
                    PositionEncoding::Utf8 => c.len_utf8(),
                    PositionEncoding::Utf16 => c.len_utf16(),
                    PositionEncoding::Utf32 => 1,
                };
                characters += 1;
            }
            (position.line as usize + 1, characters + 1)
        };
        (place(range.start), place(range.end))
    }

    fn run(command: &[String], path: &str, text: &str) -> Outcome {
        let directory = Path::new(path).parent().filter(|d| d.is_dir()).map(Path::to_path_buf);
        let mut process = Command::new(&command[0]);
        process.args(&command[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(directory) = directory {
            process.current_dir(directory);
        }
        let mut child = match process.spawn() {
            Ok(child) => child,
            Err(_) => return Outcome::Missing,
        };
        let mut stdin = child.stdin.take().unwrap();
        let input = text.to_string();
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut output = String::new();
            let _ = stdout.read_to_string(&mut output);
            output
        });
        let mut stderr = child.stderr.take().unwrap();
        let error_reader = std::thread::spawn(move || {
            let mut output = String::new();
            let _ = stderr.read_to_string(&mut output);
            output
        });
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(5)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                },
            }
        };
        let _ = writer.join();
        let output = reader.join().unwrap_or_default();
        let errors = error_reader.join().unwrap_or_default();
        match status {
            None => Outcome::Failed(format!("no answer in {} s", TIMEOUT.as_secs())),
            Some(status) if status.success() => Outcome::Formatted(output),
            // `python -m <formatter>` without the module, or a version without these options
            Some(_) if ["No module named", "No such option", "unexpected argument", "unrecognized subcommand"].iter().any(|e| errors.contains(e)) => Outcome::Missing,
            Some(_) => Outcome::Failed(errors),
        }
    }

    /// One edit replacing the lines between the lines both texts start and end with.
    fn edits(text: &str, formatted: &str, encoding: PositionEncoding) -> Vec<TextEdit> {
        if text == formatted {
            return vec![];
        }
        let old: Vec<&str> = text.split_inclusive('\n').collect();
        let new: Vec<&str> = formatted.split_inclusive('\n').collect();
        let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
        let end = old.len() - suffix;
        // the end: the start of the first common line after, or the end of the text
        let end_position = if end < old.len() || old.last().is_some_and(|l| l.ends_with('\n')) {
            Position { line: end as u32, character: 0 }
        } else {
            let last = old.last().copied().unwrap_or("");
            let width = match encoding {
                PositionEncoding::Utf8 => last.len(),
                PositionEncoding::Utf16 => last.encode_utf16().count(),
                PositionEncoding::Utf32 => last.chars().count(),
            };
            Position { line: end.saturating_sub(1) as u32, character: width as u32 }
        };
        vec![TextEdit {
            range: Range { start: Position { line: prefix as u32, character: 0 }, end: end_position },
            new_text: new[prefix..new.len() - suffix].concat(),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, edit: &TextEdit) -> String {
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let offset = |p: Position| lines[..(p.line as usize).min(lines.len())].concat().len() + p.character as usize;
        format!("{}{}{}", &text[..offset(edit.range.start)], edit.new_text, &text[offset(edit.range.end)..])
    }

    #[test]
    fn one_edit_on_the_changed_lines() {
        let text = "a = 1\nb=2\nc = 3\n";
        let formatted = "a = 1\nb = 2\nc = 3\n";
        let edits = FormattingFeature::edits(text, formatted, PositionEncoding::Utf16);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].range, Range { start: Position { line: 1, character: 0 }, end: Position { line: 2, character: 0 } });
        assert_eq!(apply(text, &edits[0]), formatted);
        assert!(FormattingFeature::edits(formatted, formatted, PositionEncoding::Utf16).is_empty());
        // a last line without newline, which the formatter adds
        let edits = FormattingFeature::edits("x=1", "x = 1\n", PositionEncoding::Utf16);
        assert_eq!(apply("x=1", &edits[0]), "x = 1\n");
    }

    #[test]
    fn ranges_are_in_characters() {
        let text = "é = 'ü'\nb=2\n";
        let range = Range { start: Position { line: 0, character: 2 }, end: Position { line: 1, character: 0 } };
        assert_eq!(FormattingFeature::char_range(text, range, PositionEncoding::Utf8), ((1, 2), (2, 1)));
        assert_eq!(FormattingFeature::char_range(text, range, PositionEncoding::Utf16), ((1, 3), (2, 1)));
        let ruff = vec!["ruff".to_string(), "format".to_string()];
        assert!(FormattingFeature::arguments(&ruff, "/a.py", Some(((1, 3), (2, 1)))).contains(&"--range=1:3-2:1".to_string()));
        let black = vec!["black".to_string()];
        assert!(FormattingFeature::arguments(&black, "/a.py", Some(((1, 3), (2, 1)))).contains(&"--line-ranges=1-1".to_string()));
    }
}
