//! `textDocument/semanticTokens/range` and `/full/delta`: the tokens of a range (those of the
//! whole file, filtered), and the edits since the tokens last sent for the document.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use lsp_types::{
    Range, SemanticToken, SemanticTokens, SemanticTokensDelta, SemanticTokensDeltaParams, SemanticTokensEdit,
    SemanticTokensFullDeltaResult, SemanticTokensParams, SemanticTokensRangeParams, SemanticTokensRangeResult,
    SemanticTokensResult,
};

use crate::core::odoo::Odoo;
use crate::threads::SessionInfo;

/// An id and the tokens sent with it.
type Sent = (String, Vec<SemanticToken>);

/// The tokens last sent for each document.
static SENT: LazyLock<Mutex<HashMap<String, Sent>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct SemanticTokensDeltaFeature;

impl SemanticTokensDeltaFeature {
    /// Gives the tokens of a full response an id, remembered for the next delta request.
    pub fn remember(uri: &lsp_types::Uri, mut tokens: SemanticTokens) -> SemanticTokens {
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_string();
        tokens.result_id = Some(id.clone());
        SENT.lock().unwrap().insert(uri.to_string(), (id, tokens.data.clone()));
        tokens
    }

    /// Forgets the tokens sent for a document the client closed.
    pub fn forget(uri: &lsp_types::Uri) {
        SENT.lock().unwrap().remove(&uri.to_string());
    }

    fn full(session: &mut SessionInfo, uri: &lsp_types::Uri) -> Option<SemanticTokens> {
        let params = SemanticTokensParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        match Odoo::semantic_tokens(session, params).ok()?? {
            SemanticTokensResult::Tokens(tokens) => Some(tokens),
            SemanticTokensResult::Partial(partial) => Some(SemanticTokens { result_id: None, data: partial.data }),
        }
    }

    pub fn range(session: &mut SessionInfo, params: SemanticTokensRangeParams) -> Option<SemanticTokensRangeResult> {
        let tokens = Self::full(session, &params.text_document.uri)?;
        Some(SemanticTokensRangeResult::Tokens(SemanticTokens { result_id: None, data: Self::in_range(&tokens.data, params.range) }))
    }

    /// The tokens starting in `range`, encoded again from the first of them.
    fn in_range(data: &[SemanticToken], range: Range) -> Vec<SemanticToken> {
        let (mut line, mut start) = (0u32, 0u32);
        let mut absolute = vec![];
        for token in data {
            if token.delta_line > 0 {
                line += token.delta_line;
                start = token.delta_start;
            } else {
                start += token.delta_start;
            }
            let position = lsp_types::Position { line, character: start };
            if position >= range.start && position < range.end {
                absolute.push((line, start, token));
            }
        }
        let (mut previous_line, mut previous_start) = (0u32, 0u32);
        absolute.into_iter().map(|(line, start, token)| {
            let delta_line = line - previous_line;
            let delta_start = if delta_line == 0 { start - previous_start } else { start };
            previous_line = line;
            previous_start = start;
            SemanticToken { delta_line, delta_start, ..*token }
        }).collect()
    }

    pub fn delta(session: &mut SessionInfo, params: SemanticTokensDeltaParams) -> Option<SemanticTokensFullDeltaResult> {
        let tokens = Self::full(session, &params.text_document.uri)?;
        let previous = SENT.lock().unwrap().get(&params.text_document.uri.to_string()).cloned();
        let tokens = Self::remember(&params.text_document.uri, tokens);
        match previous {
            Some((id, previous)) if id == params.previous_result_id => Some(SemanticTokensFullDeltaResult::TokensDelta(SemanticTokensDelta {
                result_id: tokens.result_id.clone(),
                edits: Self::edits(&previous, &tokens.data),
            })),
            _ => Some(SemanticTokensFullDeltaResult::Tokens(tokens)),
        }
    }

    /// One edit replacing what differs between the common prefix and suffix (positions in
    /// integers, 5 per token, as the protocol counts them).
    fn edits(previous: &[SemanticToken], current: &[SemanticToken]) -> Vec<SemanticTokensEdit> {
        let prefix = previous.iter().zip(current).take_while(|(a, b)| a == b).count();
        let suffix = previous[prefix..].iter().rev().zip(current[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
        let deleted = previous.len() - prefix - suffix;
        let inserted = &current[prefix..current.len() - suffix];
        if deleted == 0 && inserted.is_empty() {
            return vec![];
        }
        vec![SemanticTokensEdit { start: (prefix * 5) as u32, delete_count: (deleted * 5) as u32, data: Some(inserted.to_vec()) }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(delta_line: u32, delta_start: u32) -> SemanticToken {
        SemanticToken { delta_line, delta_start, length: 3, token_type: 0, token_modifiers_bitset: 0 }
    }

    #[test]
    fn edits_replace_the_middle() {
        let previous = vec![token(0, 0), token(1, 0), token(1, 4)];
        let current = vec![token(0, 0), token(2, 2), token(1, 4)];
        let edits = SemanticTokensDeltaFeature::edits(&previous, &current);
        assert_eq!(edits, vec![SemanticTokensEdit { start: 5, delete_count: 5, data: Some(vec![token(2, 2)]) }]);
        assert!(SemanticTokensDeltaFeature::edits(&current, &current).is_empty());
    }

    #[test]
    fn range_keeps_its_tokens_encoded_from_the_first() {
        // tokens at (0,0), (1,0), (1,4), (3,2)
        let data = vec![token(0, 0), token(1, 0), token(0, 4), token(2, 2)];
        let range = Range { start: lsp_types::Position { line: 1, character: 0 }, end: lsp_types::Position { line: 2, character: 0 } };
        assert_eq!(SemanticTokensDeltaFeature::in_range(&data, range), vec![token(1, 0), token(0, 4)]);
    }
}
