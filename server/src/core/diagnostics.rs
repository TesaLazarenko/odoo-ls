
use lsp_types::{Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, DiagnosticTag, Location, NumberOrString, Range, Uri};
use ruff_text_size::TextRange;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{constants::EXTENSION_NAME, core::file_mgr::NoqaInfo};

/// A simplified version of lsp_types::Diagnostic, with important differences:
/// - range is stored as byte offsets (so, encoding-agnostic)
/// - related information applies to same file only
#[derive(Debug, Clone)]
pub struct Diag {
    /// byte offsets
    range: TextRange,
    severity: DiagnosticSeverity,
    code: String,
    message: String,
    related_info: Vec<RelatedInfo>,
    tags: Vec<DiagnosticTag>,
    /// For the code actions: `{"name": wrong, "suggestions": [...]}` of a name that does not exist.
    data: Option<serde_json::Value>,
}

/// Equivalent to lsp_types::DiagnosticRelatedInformation, but:
/// - applies to same file only (so, no uri)
/// - range is a byte offset
#[derive(Debug, Clone)]
pub struct RelatedInfo {
    range: TextRange,
    message: String,
}

impl Diag {
    /// A diagnostic from an outside tool (oxc, tsserver), with no OLS code listed in DiagnosticCode enum.
    pub fn external(code: String, message: String, range: TextRange, severity: DiagnosticSeverity) -> Self {
        Self { code, message, severity, range, related_info: Vec::new(), tags: Vec::new(), data: None }
    }
    
    pub fn into_lsp(self, uri: &Uri, to_lsp_range: impl Fn(TextRange) -> Range) -> Diagnostic {
        let Self { range, severity, code, message, related_info, tags, data } = self;
        Diagnostic {
            range: to_lsp_range(range),
            severity: Some(severity),
            code: Some(NumberOrString::String(code)),
            source: Some(EXTENSION_NAME.to_string()),
            message,
            related_information: if related_info.is_empty() {
                None
            } else {
                Some(
                    related_info.into_iter()
                        .map(|r| r.into_lsp(uri, &to_lsp_range))
                        .collect()
                )
            },
            tags: if tags.is_empty() { None } else { Some(tags) },
            code_description: None,
            data,
        }
    }

    /// The names closest to `name` among `candidates`, for the code actions (see `closest_names`).
    pub fn has_code(&self, code: DiagnosticCode) -> bool {
        self.code == code.to_string()
    }

    pub fn with_suggestions(mut self, name: &str, candidates: impl IntoIterator<Item = String>) -> Self {
        let suggestions = closest_names(name, candidates);
        if !suggestions.is_empty() {
            self.data = Some(serde_json::json!({"name": name, "suggestions": suggestions}));
        }
        self
    }

    pub fn with_severity(mut self, severity: DiagnosticSeverity) -> Self {
        self.severity = severity;
        self
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn add_tag(&mut self, tag: DiagnosticTag) {
        self.tags.push(tag);
    }

    pub fn set_range(&mut self, range: TextRange) {
        self.range = range;
    }

    /// The report at the place `shift` gives for its range, `None` if it gives none. A related information without a
    /// place is left out.
    pub fn shifted(mut self, shift: impl Fn(TextRange) -> Option<TextRange>) -> Option<Self> {
        self.range = shift(self.range)?;
        self.related_info.retain_mut(|related| shift(related.range).map(|range| related.range = range).is_some());
        Some(self)
    }

    pub fn add_related_info(&mut self, message: String, range: TextRange) {
        self.related_info.push(RelatedInfo { message, range });
    }
}

impl RelatedInfo {
    pub fn into_lsp(self, uri: &Uri, to_lsp_range: impl Fn(TextRange) -> Range) -> DiagnosticRelatedInformation {
        let Self { range, message } = self;
        DiagnosticRelatedInformation {
            location: Location {
                uri: uri.clone(),
                range: to_lsp_range(range),
            },
            message, 
        }
    }
}

#[macro_export]
macro_rules! diagnostic_codes {
    (
        $(
            $(#[$meta:meta])* $name:ident , $default_setting:expr , $msg:expr
        ),* $(,)?
    ) => {
        use serde::{Deserialize, Serialize};
        use schemars::JsonSchema;
        use super::{DiagnosticInfo, DiagnosticSetting};

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
        pub enum DiagnosticCode {
            $(
                #[doc = $msg] $(#[$meta])* $name,
            )*
        }

        #[derive(JsonSchema)]
        #[allow(non_snake_case)]
        #[schemars(deny_unknown_fields)]
        pub struct SchemaDiagnosticCodes {
            $(
                #[doc = $msg] pub $name: Option<DiagnosticSetting>,
            )*
        }

        impl std::str::FromStr for DiagnosticCode {
            type Err = ();
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $( stringify!($name) => Ok(DiagnosticCode::$name), )*
                    _ => Err(())
                }
            }
        }

        impl std::fmt::Display for DiagnosticCode {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    $( DiagnosticCode::$name => write!(f, stringify!($name)), )*
                }
            }
        }

        pub static DIAGNOSTIC_INFOS: std::sync::LazyLock<$crate::utils::HashMap<DiagnosticCode, DiagnosticInfo>> = std::sync::LazyLock::new(|| $crate::utils::HashMap::from_iter([
            $( (DiagnosticCode::$name, DiagnosticInfo { default_setting: $default_setting, template: $msg }), )*
        ]));
    }
}

// Import the code list from a separate file
#[path = "diagnostic_codes_list.rs"]
mod diagnostic_codes_list;
pub use diagnostic_codes_list::*;


#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
pub enum DiagnosticSetting {
    Error,
    Warning,
    Info,
    Hint,
    Disabled
}

/// Central info for each diagnostic code
pub struct DiagnosticInfo {
    pub default_setting: DiagnosticSetting,
    pub template: &'static str,
}

use crate::threads::SessionInfo;

/// Get the current severity for a code (default or overridden) using the session's config
pub fn get_severity(
    code: DiagnosticCode,
    session: &SessionInfo,
) -> Option<DiagnosticSeverity> {
    let setting = session.sync_odoo.config.diagnostic_settings().get(&code).cloned()
        .unwrap_or(DIAGNOSTIC_INFOS[&code].default_setting);
    match setting {
        DiagnosticSetting::Error => Some(DiagnosticSeverity::ERROR),
        DiagnosticSetting::Warning => Some(DiagnosticSeverity::WARNING),
        DiagnosticSetting::Info => Some(DiagnosticSeverity::INFORMATION),
        DiagnosticSetting::Hint => Some(DiagnosticSeverity::HINT),
        DiagnosticSetting::Disabled => None,
    }
}

/// Format the message for a code with named parameters
pub fn format_message(code: DiagnosticCode, params:&[&str]) -> String {
    let template = DIAGNOSTIC_INFOS[&code].template;
    let mut msg = template.to_string();
    for (i, value) in params.iter().enumerate() {
        let placeholder = format!("{{{}}}", i);
        msg = msg.replace(&placeholder, value);
    }
    msg
}

/// Create a diagnostic, using the session's config for overrides
/// returns None if the diagnostic is disabled by the session's noqa config or user config
/// The candidates at most a third of the length away from `name` (one edit at least), the
/// closest first, three at most.
pub fn closest_names(name: &str, candidates: impl IntoIterator<Item = String>) -> Vec<String> {
    fn levenshtein(a: &str, b: &str) -> usize {
        let b: Vec<char> = b.chars().collect();
        let mut previous: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.chars().enumerate() {
            let mut current = vec![i + 1];
            for (j, cb) in b.iter().enumerate() {
                current.push((previous[j] + usize::from(ca != *cb)).min(previous[j + 1] + 1).min(current[j] + 1));
            }
            previous = current;
        }
        previous[b.len()]
    }
    let mut close: Vec<(usize, String)> = candidates.into_iter()
        .map(|candidate| (levenshtein(name, &candidate), candidate))
        .filter(|(distance, candidate)| *distance > 0 && *distance <= (name.chars().count().max(candidate.chars().count()) / 3).max(1))
        .collect();
    close.sort();
    close.dedup_by(|a, b| a.1 == b.1);
    close.into_iter().take(3).map(|(_, name)| name).collect()
}

pub fn create_diag(
    session: &SessionInfo,
    code: DiagnosticCode,
    params: &[&str],
    range: TextRange,
) -> Option<Diag> {
    let code_string = code.to_string();
    match &session.current_noqa {
        NoqaInfo::All => return None,
        NoqaInfo::Codes(codes) => if codes.contains(&code_string) {return None},
        NoqaInfo::None => {}
    }
    let severity = get_severity(code, session)?;
    Some(Diag {
        range,
        severity,
        message: format_message(code, params),
        code: code_string,
        related_info: Vec::new(),
        tags: Vec::new(),
        data: None,
    })
}
