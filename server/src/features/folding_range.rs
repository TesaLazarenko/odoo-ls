//! `textDocument/foldingRange`: the blocks of a Python file (definitions, compound statements,
//! multi-line expressions and docstrings, groups of imports and of comments) and the elements of
//! an XML file.

use lsp_types::{FoldingRange, FoldingRangeKind, FoldingRangeParams};
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::{Ranged, TextSize};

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
            Self::comment_blocks(&text, &mut ranges);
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

    /// Consecutive lines of comments.
    fn comment_blocks(text: &str, ranges: &mut Vec<FoldingRange>) {
        let mut start: Option<u32> = None;
        let mut last = 0u32;
        for (index, line) in text.lines().enumerate() {
            let index = index as u32;
            if line.trim_start().starts_with('#') {
                if start.is_none() {
                    start = Some(index);
                }
                last = index;
            } else if let Some(s) = start.take() {
                Self::fold(ranges, s, last, Some(FoldingRangeKind::Comment));
            }
        }
        if let Some(s) = start {
            Self::fold(ranges, s, last, Some(FoldingRangeKind::Comment));
        }
    }

    /// An element over several lines, up to the line before its closing tag; a comment.
    fn xml(session: &SessionInfo, info: FileInfoKey, text: &str, ranges: &mut Vec<FoldingRange>) {
        let Ok(document) = roxmltree::Document::parse(text) else { return };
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
