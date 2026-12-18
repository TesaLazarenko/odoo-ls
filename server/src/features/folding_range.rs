//! `textDocument/foldingRange`: the blocks of a Python file (definitions, compound statements,
//! multi-line expressions and docstrings, groups of imports and of comments) and the elements of
//! an XML file.

use lsp_types::{FoldingRange, FoldingRangeKind, FoldingRangeParams};
use ruff_python_ast::{Expr, Stmt};
use ruff_python_trivia::{is_python_whitespace, CommentRanges};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::file_mgr::FileInfoKey;
use crate::features::lsp_requests::opened_file;
use crate::threads::SessionInfo;

pub struct FoldingRangeFeature;

impl FoldingRangeFeature {
    pub fn get(session: &mut SessionInfo, params: FoldingRangeParams) -> Option<Vec<FoldingRange>> {
        let file = opened_file(session, &params.text_document.uri)?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let mut ranges = vec![];
        if file.path.ends_with(".py") || file.path.ends_with(".pyi") {
            let ast = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().cloned()?;
            let line_of = |offset: TextSize| session.file_mgr()[file.info].offset_to_position(offset.to_u32(), session.sync_odoo.encoding).line;
            Self::python_body(ast.get_stmts(), &line_of, &mut ranges);
            Self::comment_blocks(&text, &CommentRanges::from(ast.parsed.tokens()), &line_of, &mut ranges);
        } else if file.path.ends_with(".xml") {
            Self::xml(session, file.info, &text, &mut ranges);
        }
        ranges.retain(|r| r.end_line > r.start_line);
        ranges.sort_by_key(|r| (r.start_line, std::cmp::Reverse(r.end_line)));
        ranges.dedup_by_key(|r| (r.start_line, r.end_line));
        Some(ranges)
    }

    fn fold(ranges: &mut Vec<FoldingRange>, start_line: u32, end_line: u32, kind: Option<FoldingRangeKind>) {
        if end_line > start_line {
            ranges.push(FoldingRange { start_line, start_character: None, end_line, end_character: None, kind, collapsed_text: None });
        }
    }

    /// From the line of `start` to the last line of `body`.
    fn block(ranges: &mut Vec<FoldingRange>, line_of: &dyn Fn(TextSize) -> u32, start: TextSize, body: &[Stmt]) {
        if let Some(last) = body.last() {
            Self::fold(ranges, line_of(start), line_of(last.end()), Some(FoldingRangeKind::Region));
        }
    }

    fn python_body(stmts: &[Stmt], line_of: &dyn Fn(TextSize) -> u32, ranges: &mut Vec<FoldingRange>) {
        // consecutive imports
        let mut imports: Option<(u32, u32)> = None;
        for stmt in stmts {
            if matches!(stmt, Stmt::Import(_) | Stmt::ImportFrom(_)) {
                let (start, end) = (line_of(stmt.start()), line_of(stmt.end()));
                imports = Some(imports.map_or((start, end), |(s, _)| (s, end)));
                continue;
            }
            if let Some((start, end)) = imports.take() {
                Self::fold(ranges, start, end, Some(FoldingRangeKind::Imports));
            }
            Self::python_stmt(stmt, line_of, ranges);
        }
        if let Some((start, end)) = imports {
            Self::fold(ranges, start, end, Some(FoldingRangeKind::Imports));
        }
    }

    fn python_stmt(stmt: &Stmt, line_of: &dyn Fn(TextSize) -> u32, ranges: &mut Vec<FoldingRange>) {
        match stmt {
            Stmt::FunctionDef(f) => {
                Self::block(ranges, line_of, f.name.start(), &f.body);
                Self::python_body(&f.body, line_of, ranges);
            },
            Stmt::ClassDef(c) => {
                Self::block(ranges, line_of, c.name.start(), &c.body);
                Self::python_body(&c.body, line_of, ranges);
            },
            Stmt::If(i) => {
                Self::block(ranges, line_of, i.start(), &i.body);
                Self::python_body(&i.body, line_of, ranges);
                for clause in i.elif_else_clauses.iter() {
                    Self::block(ranges, line_of, clause.start(), &clause.body);
                    Self::python_body(&clause.body, line_of, ranges);
                }
            },
            Stmt::For(f) => {
                Self::block(ranges, line_of, f.start(), &f.body);
                Self::python_body(&f.body, line_of, ranges);
                Self::python_body(&f.orelse, line_of, ranges);
            },
            Stmt::While(w) => {
                Self::block(ranges, line_of, w.start(), &w.body);
                Self::python_body(&w.body, line_of, ranges);
                Self::python_body(&w.orelse, line_of, ranges);
            },
            Stmt::With(w) => {
                Self::block(ranges, line_of, w.start(), &w.body);
                Self::python_body(&w.body, line_of, ranges);
            },
            Stmt::Try(t) => {
                Self::block(ranges, line_of, t.start(), &t.body);
                Self::python_body(&t.body, line_of, ranges);
                for handler in t.handlers.iter().filter_map(|h| h.as_except_handler()) {
                    Self::block(ranges, line_of, handler.start(), &handler.body);
                    Self::python_body(&handler.body, line_of, ranges);
                }
                Self::python_body(&t.orelse, line_of, ranges);
                Self::python_body(&t.finalbody, line_of, ranges);
            },
            Stmt::Match(m) => {
                if let Some(last) = m.cases.last() {
                    Self::fold(ranges, line_of(m.start()), line_of(last.end()), Some(FoldingRangeKind::Region));
                }
                for case in m.cases.iter() {
                    Self::block(ranges, line_of, case.start(), &case.body);
                    Self::python_body(&case.body, line_of, ranges);
                }
            },
            // a docstring, a multi-line value (`_sql_constraints = [...]`, a call over several lines)
            Stmt::Expr(e) if matches!(&*e.value, Expr::StringLiteral(_)) => {
                Self::fold(ranges, line_of(stmt.start()), line_of(stmt.end()), Some(FoldingRangeKind::Comment));
            },
            Stmt::Expr(_) | Stmt::Assign(_) | Stmt::AnnAssign(_) | Stmt::AugAssign(_) | Stmt::Return(_) => {
                Self::fold(ranges, line_of(stmt.start()), line_of(stmt.end()), Some(FoldingRangeKind::Region));
            },
            _ => {},
        }
    }

    /// Consecutive lines of comments: the comment tokens that stand alone on their line. A `#` line inside a string
    /// is not one, nor a comment after code.
    fn comment_blocks(text: &str, comments: &[TextRange], line_of: &dyn Fn(TextSize) -> u32, ranges: &mut Vec<FoldingRange>) {
        let mut block: Option<(u32, u32)> = None;
        for comment in comments.iter().filter(|comment| is_own_line(text, comment.start())) {
            let line = line_of(comment.start());
            block = match block {
                Some((start, last)) if line == last + 1 => Some((start, line)),
                Some((start, last)) => {
                    Self::fold(ranges, start, last, Some(FoldingRangeKind::Comment));
                    Some((line, line))
                },
                None => Some((line, line)),
            };
        }
        if let Some((start, last)) = block {
            Self::fold(ranges, start, last, Some(FoldingRangeKind::Comment));
        }
    }

    /// An element over several lines, up to the line before its closing tag; a comment.
    fn xml(session: &SessionInfo, info: FileInfoKey, text: &str, ranges: &mut Vec<FoldingRange>) {
        // the folds of a file that does not parse are those of its repair; its text may be longer than `text`
        let mut buffer = String::new();
        let Some(tree) = crate::features::xml_repair::parse(text, &mut buffer) else { return };
        let (document, text) = (tree.document, tree.text);
        let line_of = |offset: usize| session.file_mgr()[info].offset_to_position(offset as u32, session.sync_odoo.encoding).line;
        for node in document.descendants() {
            let range = node.range();
            let (start, end) = (line_of(range.start), line_of(range.end));
            if node.is_element() {
                // the closing tag stays visible
                let closing_on_own_line = text[..range.end].rsplit_once('\n').is_some_and(|(_, last)| last.trim_start().starts_with("</"));
                Self::fold(ranges, start, if closing_on_own_line { end.saturating_sub(1) } else { end }, Some(FoldingRangeKind::Region));
            } else if node.is_comment() {
                Self::fold(ranges, start, end, Some(FoldingRangeKind::Comment));
            }
        }
    }
}

/// Whether only whitespace precedes `offset` on its line. False for an offset outside `text` (unlike
/// `CommentRanges::is_own_line`, which panics).
pub(crate) fn is_own_line(text: &str, offset: TextSize) -> bool {
    text.get(..offset.to_usize()).is_some_and(|before| {
        before.chars().rev().take_while(|&c| c != '\n' && c != '\r').all(is_python_whitespace)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruff_python_ast::PySourceType;
    use ruff_python_parser::parse_unchecked_source;

    fn comment_folds(text: &str) -> Vec<(u32, u32)> {
        let parsed = parse_unchecked_source(text, PySourceType::Python);
        let comments = CommentRanges::from(parsed.tokens());
        let line_of = |offset: TextSize| text[..offset.to_usize()].matches('\n').count() as u32;
        let mut ranges = vec![];
        FoldingRangeFeature::comment_blocks(text, &comments, &line_of, &mut ranges);
        assert!(ranges.iter().all(|r| r.kind == Some(FoldingRangeKind::Comment)));
        ranges.iter().map(|r| (r.start_line, r.end_line)).collect()
    }

    #[test]
    fn comment_blocks_skip_strings() {
        let text = "{\n    'name': 'X',\n    'description': \"\"\"\n# Title\n## Section\ntext\n\"\"\",\n}\n# real comment 1\n# real comment 2\nx = 1  # trailing\n# single\n";
        // lines 3-4 are in the string; `# trailing` (line 10) is not a comment line, so `# single` stays alone
        assert_eq!(comment_folds(text), vec![(8, 9)]);
    }

    #[test]
    fn comment_blocks_group_adjacent_lines() {
        let text = "# a\n# b\n\n    # c\n\t# d\n    # e\nx = 1  # f\n# g\n# h";
        assert_eq!(comment_folds(text), vec![(0, 1), (3, 5), (7, 8)]);
        assert!(comment_folds("x = 1\n").is_empty());
    }

    #[test]
    fn is_own_line_outside_text() {
        assert!(is_own_line("  # a", TextSize::new(2)));
        assert!(!is_own_line("x # a", TextSize::new(2)));
        assert!(!is_own_line("# a", TextSize::new(40)));
    }
}
