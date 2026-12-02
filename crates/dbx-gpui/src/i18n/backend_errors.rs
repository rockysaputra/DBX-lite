//! `i18n/backend-errors.ts` `translateBackendError` for plain-string backend errors: known
//! English messages become their i18n keys (with captured params), the rest pass through.
//! Structured `BackendError` envelopes go through `translate_structured_backend_error`.

use std::sync::OnceLock;

use dbx_core::backend_error::{BackendError, BackendMessageParam};
use regex::Regex;

use super::Translate;
use crate::connections::js::{self, DOT, WS};

const PHOENIX_DRIVER_NOT_INSTALLED_ERROR: &str =
    "Apache Phoenix JDBC driver is not installed. Install it from the Driver Manager, then retry.";
const PHOENIX_JDBC_PLUGIN_NOT_INSTALLED_ERROR: &str =
    "DBX JDBC plugin is not installed. Install Apache Phoenix JDBC from the Driver Manager, then retry.";
const AGENT_RPC_ERROR_DATA_MARKER: &str = "\nDBX_AGENT_ERROR_DATA:";

/// `taggedAiCliErrorKeys`: `[code] detail` errors from the AI CLI integrations.
const TAGGED_AI_CLI_ERROR_CODES: &[&str] = &[
    "claudeCodeNotInstalled",
    "claudeCodeCliPathInvalid",
    "claudeCodeEnvInvalid",
    "claudeCodeEnvReserved",
    "claudeCodeNotAuthenticated",
    "claudeCodeMcpConfigInvalid",
    "dbxMcpMissing",
    "claudeCodeMcpStartupFailed",
    "claudeCodeCommandLineTooLong",
    "claudeCodeRunFailed",
    "piAgentNotInstalled",
    "piAgentCliPathInvalid",
    "piAgentEnvInvalid",
    "piAgentEnvReserved",
    "piAgentNotAuthenticated",
    "piAgentMcpStartupFailed",
    "piAgentTimeout",
    "piAgentProtocolError",
    "piAgentModelInvalid",
    "piAgentRunFailed",
    "openCodeNotInstalled",
    "openCodeCliPathInvalid",
    "openCodeEnvInvalid",
    "openCodeEnvReserved",
    "openCodeNotAuthenticated",
    "openCodeMcpStartupFailed",
    "openCodeTimeout",
    "openCodeProtocolError",
    "openCodeRunFailed",
    "cursorNotInstalled",
    "cursorCliPathInvalid",
    "grokCliNotInstalled",
    "grokCliPathInvalid",
    "grokCliEnvInvalid",
    "grokCliEnvReserved",
    "grokCliNotAuthenticated",
    "grokCliMcpStartupFailed",
    "grokCliCommandLineTooLong",
    "grokCliRunFailed",
    "codeBuddyNotInstalled",
    "codeBuddyCliPathInvalid",
    "codeBuddyEnvInvalid",
    "codeBuddyEnvReserved",
    "codeBuddyNotAuthenticated",
    "codeBuddyTimeout",
    "codeBuddyMcpConfigInvalid",
    "codeBuddyMcpStartupFailed",
    "codeBuddyProtocolError",
    "codeBuddyRunFailed",
    "qoderNotInstalled",
    "qoderCliPathInvalid",
    "qoderEnvInvalid",
    "qoderEnvReserved",
    "qoderNotAuthenticated",
    "qoderTimeout",
    "qoderMcpConfigInvalid",
    "qoderMcpStartupFailed",
    "qoderProtocolError",
    "qoderRunFailed",
    "cursorEnvInvalid",
    "cursorEnvReserved",
    "cursorNotAuthenticated",
    "cursorMcpStartupFailed",
    "cursorTimeout",
    "cursorProtocolError",
    "cursorRunFailed",
];

/// `patterns` + `paramNames`, in order. JS `.` is [`DOT`], `\s` is [`WS`], `\d` is `[0-9]`.
fn patterns() -> &'static [(Regex, &'static str, &'static [&'static str])] {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str, &'static [&'static str])>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let table: [(String, &'static str, &'static [&'static str]); 42] = [
            (format!(r"^({DOT}+?) driver is not installed\. Please install it from the Driver Manager\.$"), "connection.driverNotInstalled", &["driver"]),
            (format!(r"^JRE ({DOT}+?) runtime is not installed\. Please install it from the Driver Manager\.$"), "connection.jreNotInstalled", &["jre"]),
            (r"^System Java runtime was not found on PATH\. Please install Java or choose a custom Java executable\.$".into(), "connection.systemJavaNotFound", &[]),
            (r"^Custom Java runtime path is empty\. Please choose a Java executable\.$".into(), "connection.customJavaPathEmpty", &[]),
            (r"^Agent requires Java 21, but DBX started it with an older Java runtime\. Use DBX managed JRE 21 or select a Java 21 executable in Driver Manager\.".into(), "connection.agentJavaTooOld", &[]),
            (r"^JDBC plugin is not installed\. Install the optional JDBC plugin to use this connection\.$".into(), "connection.jdbcPluginNotInstalled", &[]),
            (r"GBASEDBTSERVER[\s\S]*DBSERVERNAME[\s\S]*DBSERVERALIASES".into(), "connection.gbaseServerMismatch", &[]),
            (format!(r"^ai\.configNameExists:({DOT}+)$"), "ai.configNameExists", &["name"]),
            (r"NACOS_ERROR\[(?:v3ManagedNamespacesRequired|managedNamespacesRequired)\]:[\s\S]*$".into(), "nacos.nacosManagedNamespacesRequired", &[]),
            (r"NACOS_ERROR\[managedNamespaceAccessDenied\]: One or more configured namespace IDs are not readable: ([\s\S]+)$".into(), "nacos.nacosManagedNamespaceAccessDenied", &["detail"]),
            (r"^HTTP CONNECT proxy connection successful \(([0-9]+)\)$".into(), "settings.tunnelsHttpTestSuccess", &["code"]),
            (r"^SOCKS5 proxy connection successful$".into(), "settings.tunnelsSocks5TestSuccess", &[]),
            (r"^SSH tunnel connection successful$".into(), "settings.tunnelsTestSuccess", &[]),
            (r"^Proxy host is required\.$".into(), "settings.tunnelsProxyHostRequired", &[]),
            (r"^Proxy port is required\.$".into(), "settings.tunnelsProxyPortRequired", &[]),
            (r"^SSH host is required\.$".into(), "settings.tunnelsSshHostRequired", &[]),
            (r"^Tunnel test is not supported for HTTP tunnel profiles\.$".into(), "settings.tunnelsHttpTunnelUnsupported", &[]),
            (r"^Proxy connection timed out \(([^)]+)\)$".into(), "settings.tunnelsProxyTimedOut", &["duration"]),
            (format!(r"^Failed to connect to proxy: ({DOT}+)$"), "settings.tunnelsProxyConnectFailed", &["error"]),
            (format!(r"^Proxy handshake failed \([^)]+\): ({DOT}+)$"), "settings.tunnelsProxyHandshakeFailed", &["error"]),
            (r"^Proxy handshake timed out \(([^)]+)\)$".into(), "settings.tunnelsProxyHandshakeTimedOut", &["duration"]),
            (format!(r"^HTTP proxy CONNECT failed: ({DOT}+)$"), "settings.tunnelsHttpConnectFailed", &["detail"]),
            (r"^Invalid SOCKS proxy version: ([0-9]+)$".into(), "settings.tunnelsSocksInvalidVersion", &["version"]),
            (r"^SOCKS username or password is too long$".into(), "settings.tunnelsSocksAuthTooLong", &[]),
            (r"^SOCKS proxy authentication failed$".into(), "settings.tunnelsSocksAuthFailed", &[]),
            (r"^SOCKS proxy rejected all supported auth methods$".into(), "settings.tunnelsSocksAuthRejected", &[]),
            (r"^SOCKS proxy selected unsupported auth method: ([0-9]+)$".into(), "settings.tunnelsSocksUnsupportedAuth", &["method"]),
            (r"^Proxy host too long for SOCKS5 domain address$".into(), "settings.tunnelsSocksHostTooLong", &[]),
            (r"^SOCKS proxy connect rejected \(code ([0-9]+)\)$".into(), "settings.tunnelsSocksConnectRejected", &["code"]),
            (r"^Unsupported SOCKS bound address type: ([0-9]+)$".into(), "settings.tunnelsSocksUnsupportedAddrType", &["type"]),
            (format!(r"^(?:SSH layer [0-9]+ failed:{WS}*)?SSH keyboard-interactive authentication was cancelled$"), "connection.sshTotpCancelled", &[]),
            (r"^Streaming export is unsupported for this query\. Simplify it or use a supported driver\.$".into(), "exportProgress.streamingUnsupported", &[]),
            (r"^Streaming export needs a result-set session, but this driver returned no session_id\.$".into(), "exportProgress.agentSessionMissing", &[]),
            (r"^The previous DuckDB query is still stopping\. Please try again shortly\.$".into(), "editor.duckdbDraining", &[]),
            (format!(r"^Failed to remove the old JRE directory: ({DOT}+)\nPossible causes:[\s\S]*\(original error: ([\s\S]+)\)$"), "driverStore.jreDirRemoveFailedWindows", &["path", "error"]),
            (format!(r"^Failed to remove the old JRE directory: ({DOT}+) \(original error: ([\s\S]+)\)$"), "driverStore.jreDirRemoveFailed", &["path", "error"]),
            (format!(r"^JRE ({DOT}+?) is in use by drivers: ({DOT}+)\. Uninstall them first\.$"), "driverStore.jreInUseByDrivers", &["jre", "drivers"]),
            (r"^agent-registry\.json not found in the ZIP; not a valid offline driver package\.$".into(), "driverStore.offlinePackageRegistryMissing", &[]),
            (format!(r"^Close these database connections before updating drivers: ({DOT}+)$"), "driverStore.driverUpdateBlocked", &["labels"]),
            (r"^Kafka does not support unloading topics$".into(), "mqClients.unloadTopicUnsupportedKafka", &[]),
            (format!(r"^file does not exist: ({DOT}+)$"), "common.fileNotFound", &["path"]),
            (r"^Please try again in ([0-9]+)s$".into(), "auth.rateLimited", &["seconds"]),
        ];
        table.into_iter().map(|(pattern, key, names)| (Regex::new(&pattern).expect("valid regex"), key, names)).collect()
    })
}

/// `sanitizeBackendErrorMessage`: drops a trailing agent `DBX_AGENT_ERROR_DATA:` JSON object.
pub fn sanitize_backend_error_message(message: &str) -> &str {
    let Some(index) = message.rfind(AGENT_RPC_ERROR_DATA_MARKER) else { return message };
    let raw = js::trim(&message[index + AGENT_RPC_ERROR_DATA_MARKER.len()..]);
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Object(_)) => js::trim_end(&message[..index]),
        _ => message,
    }
}

/// `translateBackendError(t, error)` for a plain string error.
pub fn translate_backend_error(t: Translate, error: &str) -> String {
    let message = sanitize_backend_error_message(error);
    if message == PHOENIX_DRIVER_NOT_INSTALLED_ERROR || message == PHOENIX_JDBC_PLUGIN_NOT_INSTALLED_ERROR {
        return t("connection.phoenixDriverNotInstalled", &[]);
    }

    let tagged = js::js_regex!(format!(r"^\[([A-Za-z][A-Za-z0-9]+)\]{WS}*([\s\S]*)$"));
    if let Some(caps) = tagged.captures(message) {
        let code = &caps[1];
        if TAGGED_AI_CLI_ERROR_CODES.contains(&code) {
            let detail = js::trim(&caps[2]);
            let details =
                if detail.is_empty() { String::new() } else { format!("{}\n{detail}", t("ai.cliErrors.details", &[])) };
            return [
                t(&format!("ai.cliErrors.{code}"), &[]),
                t("ai.cliErrors.code", &[("code", code)]),
                t("ai.cliErrors.reportHint", &[]),
                details,
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        }
    }

    for (regex, key, names) in patterns() {
        if let Some(caps) = regex.captures(message) {
            let params: Vec<(&str, &str)> =
                names.iter().enumerate().filter_map(|(i, name)| caps.get(i + 1).map(|m| (*name, m.as_str()))).collect();
            return t(key, &params);
        }
    }
    message.to_string()
}

/// `GENERIC_TRANSPORT_FAILURE_MESSAGE` (`lib/backend/errorUtils.ts`): never shown as a detail.
const GENERIC_TRANSPORT_FAILURE_MESSAGE: &str = "Backend request failed";

/// The parts of a structured `BackendError` that `translateStructuredBackendError` reads. Kept
/// apart from `BackendError` (whose fields are private to dbx-core) so the fixture replay can
/// build it from JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredErrorParts {
    pub message_key: String,
    /// `messageParams`, rendered as strings (the `t` callback only takes strings).
    pub message_params: Vec<(String, String)>,
    pub detail: Option<String>,
    /// `diagnostics.adapterCode`, before the letter-led check.
    pub adapter_code: Option<String>,
}

impl From<&BackendError> for StructuredErrorParts {
    fn from(error: &BackendError) -> Self {
        let message_params = error
            .message_params()
            .iter()
            .map(|(name, value)| {
                let rendered = match value {
                    BackendMessageParam::String(text) => text.clone(),
                    BackendMessageParam::Integer(number) => number.to_string(),
                    BackendMessageParam::Boolean(flag) => flag.to_string(),
                };
                (name.clone(), rendered)
            })
            .collect();
        // `BackendErrorDiagnostics` has no accessors; its JSON form is the public contract.
        let adapter_code = serde_json::to_value(error).ok().and_then(|json| {
            json.pointer("/diagnostics/adapterCode").and_then(|code| code.as_str().map(str::to_string))
        });
        Self {
            message_key: error.message_key().to_string(),
            message_params,
            detail: error.detail().map(str::to_string),
            adapter_code,
        }
    }
}

/// A command `Err`: a structured envelope, or the plain string older paths still produce.
#[derive(Debug, Clone, PartialEq)]
pub enum BackendErrorOrString {
    Structured(BackendError),
    Plain(String),
}

/// `usableFallbackDetail`.
fn usable_fallback_detail(value: Option<&str>) -> Option<String> {
    let detail = js::trim(sanitize_backend_error_message(value?));
    if detail.is_empty() || detail == GENERIC_TRANSPORT_FAILURE_MESSAGE {
        return None;
    }
    Some(detail.to_string())
}

/// `/^[A-Za-z][A-Za-z0-9_.-]{0,63}$/`: a code that starts with a digit (SQLSTATE `42P01`) is dropped.
fn is_displayable_adapter_code(code: &str) -> bool {
    let mut chars = code.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic())
        && code.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `translateStructuredBackendError` over its parts.
pub fn translate_structured_parts(t: Translate, parts: &StructuredErrorParts, fallback_detail: Option<&str>) -> String {
    let params: Vec<(&str, &str)> =
        parts.message_params.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
    let translated = t(&parts.message_key, &params);
    let summary = if translated != parts.message_key { translated } else { t("backendErrors.unknown", &[]) };

    // `error.detail ? sanitize(detail).trim() : usableFallbackDetail(fallback)`: an empty string is falsy.
    let mut detail: Option<String> = match parts.detail.as_deref() {
        Some(raw) if !raw.is_empty() => Some(js::trim(sanitize_backend_error_message(raw)).to_string()),
        _ => usable_fallback_detail(fallback_detail),
    };
    // A caller may pass an already composed "summary\n\noriginal" cell; keep the summary singular.
    if let Some(current) = &detail {
        let prefix = format!("{summary}\n\n");
        if !current.is_empty() && current.starts_with(&prefix) {
            let rest = js::trim(&current[prefix.len()..]);
            detail = if rest.is_empty() { None } else { Some(rest.to_string()) };
        }
    }
    let adapter_code = parts.adapter_code.as_deref().filter(|code| is_displayable_adapter_code(code));
    // `detail && adapterCode ? "[code] detail" : (detail ?? adapterCode)`
    let diagnostic_detail: Option<String> = match (&detail, adapter_code) {
        (Some(text), Some(code)) if !text.is_empty() => Some(format!("[{code}] {text}")),
        (Some(text), _) => Some(text.clone()),
        (None, code) => code.map(str::to_string),
    };
    match diagnostic_detail {
        Some(text) if !text.is_empty() && text != summary => format!("{summary}\n\n{text}"),
        _ => summary,
    }
}

/// `translateStructuredBackendError(t, error, fallbackDetail)` (`i18n/backend-errors.ts:191-205`).
pub fn translate_structured_backend_error(t: Translate, error: &BackendError, fallback_detail: Option<&str>) -> String {
    translate_structured_parts(t, &StructuredErrorParts::from(error), fallback_detail)
}

/// `translateBackendError(t, error, fallbackDetail)` for an `Err` that may be structured or plain.
pub fn translate_any_backend_error(
    t: Translate,
    error: &BackendErrorOrString,
    fallback_detail: Option<&str>,
) -> String {
    match error {
        BackendErrorOrString::Structured(structured) => {
            translate_structured_backend_error(t, structured, fallback_detail)
        }
        BackendErrorOrString::Plain(message) => translate_backend_error(t, message),
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::backend_error::BackendError;

    use super::*;
    use crate::i18n::{I18n, Locale};

    fn english(key: &str, args: &[(&str, &str)]) -> String {
        static TABLE: std::sync::OnceLock<I18n> = std::sync::OnceLock::new();
        TABLE.get_or_init(|| I18n::new(Locale::En)).translate(key, args)
    }

    fn parts(key: &str, detail: Option<&str>, adapter: Option<&str>) -> StructuredErrorParts {
        StructuredErrorParts {
            message_key: key.into(),
            message_params: vec![],
            detail: detail.map(str::to_string),
            adapter_code: adapter.map(str::to_string),
        }
    }

    #[test]
    fn digit_led_adapter_code_is_dropped() {
        let sql = "backendErrors.jdbc.sqlFailed";
        let with = |adapter: &str| {
            translate_structured_parts(&english, &parts(sql, Some("relation does not exist"), Some(adapter)), None)
        };
        assert!(!with("42P01").contains("42P01"));
        assert!(with("ORA-00942").contains("[ORA-00942] relation does not exist"));
        assert!(!with("1bad code").contains("1bad"));
    }

    #[test]
    fn adapter_code_alone_is_the_detail() {
        let text = translate_structured_parts(
            &english,
            &parts("backendErrors.jdbc.sqlFailed", None, Some("ER_PARSE_ERROR")),
            None,
        );
        assert!(text.ends_with("\n\nER_PARSE_ERROR"));
    }

    #[test]
    fn unknown_key_uses_the_unknown_summary() {
        let text =
            translate_structured_parts(&english, &parts("backendErrors.noSuchKeyHere", Some("raw detail"), None), None);
        assert_eq!(text, format!("{}\n\nraw detail", english("backendErrors.unknown", &[])));
    }

    #[test]
    fn detail_repeating_the_summary_is_stripped() {
        let summary = english("backendErrors.jdbc.sqlFailed", &[]);
        let composed = format!("{summary}\n\nthe original");
        let text =
            translate_structured_parts(&english, &parts("backendErrors.jdbc.sqlFailed", Some(&composed), None), None);
        assert_eq!(text, composed);
    }

    #[test]
    fn fallback_detail_is_used_without_a_detail_and_generic_failure_is_not() {
        let key = "backendErrors.jdbc.sqlFailed";
        let used = translate_structured_parts(&english, &parts(key, None, None), Some("driver said no"));
        assert!(used.ends_with("\n\ndriver said no"));
        let generic = translate_structured_parts(&english, &parts(key, None, None), Some("Backend request failed"));
        assert_eq!(generic, english(key, &[]));
    }

    #[test]
    fn real_envelope_translates_with_its_native_detail() {
        let error = BackendError::from_sql_detail("no such table: nope");
        let text = translate_structured_backend_error(&english, &error, None);
        assert!(text.ends_with("\n\nno such table: nope"), "{text}");
        let any = translate_any_backend_error(&english, &BackendErrorOrString::Structured(error), None);
        assert_eq!(any, text);
    }

    #[test]
    fn plain_string_goes_through_the_pattern_table() {
        let plain = BackendErrorOrString::Plain("Please try again in 42s".into());
        assert_eq!(
            translate_any_backend_error(&english, &plain, None),
            english("auth.rateLimited", &[("seconds", "42")])
        );
        let unknown = BackendErrorOrString::Plain("no such table: nope".into());
        assert_eq!(translate_any_backend_error(&english, &unknown, None), "no such table: nope");
    }
}
