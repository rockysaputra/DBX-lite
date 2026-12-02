//! Connection import: the files DBX, Navicat, DBeaver and DataGrip write, read into one
//! [`ConnectionBundle`].
//!
//! Mirrors `stores/connectionStore.ts` (`readImportFile` :8742, `readDbeaverImportFile` :8619,
//! `readDataGripImportFile` :8669, `parseConnectionsImport` :8786, `applyConnectionsImport`
//! :8818), `lib/connection/connectionConfigTransfer.ts`, `lib/backend/configCrypto.ts` and
//! `lib/imports/{navicat,dbeaver,datagrip}Import.ts`. `tests/connection_transfer.rs` replays the
//! `connection-transfer-parity.json` fixture the Vue sources generate.
//!
//! Secrets: a bundle holds the passwords of the file in memory, so none of its types derives
//! `Debug` over its data (they print counts), error values carry no file content, and nothing here
//! writes a file. Persisting goes through [`ConnectionRepository`](super::ConnectionRepository),
//! which splits every secret into the Keychain vault.
//!
//! Untrusted input: a file is read up to [`MAX_IMPORT_BYTES`], JSON nesting is bounded by
//! serde_json, XML by roxmltree (DTDs refused, [`MAX_XML_NODES`] nodes), and every malformed
//! shape ends in a [`TransferError`], never a panic.
//!
//! Blocking work (reading files, PBKDF2 and AES, parsing) belongs on `services::runtime()`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use dbx_core::models::connection::{ConnectionConfig, TransportLayerConfig};
use serde_json::{json, Value};

use crate::connections::js;
use crate::sidebar::layout::SidebarLayout;

pub mod apply;
pub mod bundle;
mod common;
pub mod crypto;
pub mod datagrip;
pub mod dbeaver;
mod jdbc_url;
pub mod navicat;

pub use crypto::{decrypt_config, encrypt_config, encrypt_config_with, is_encrypted_config};
pub use datagrip::{
    datagrip_keychain_service, datagrip_uuid_map, is_datagrip_import_payload, match_datagrip_import_files,
    DatagripPayload,
};
pub use dbeaver::is_dbeaver_import_payload;

/// The largest file a connection import reads (a real export is a few hundred KB).
pub const MAX_IMPORT_BYTES: u64 = 32 * 1024 * 1024;
/// roxmltree's node bound for the XML sources.
pub(crate) const MAX_XML_NODES: u32 = 2_000_000;
/// The deepest element nesting the XML sources are read at (their files nest 3 or 4 deep). It keeps
/// the per-element text lookups linear on hostile input.
pub(crate) const MAX_XML_DEPTH: usize = 256;

/// Parses an XML source the way every importer does: leading whitespace dropped (the declaration
/// must start the document; the Vue parser tolerates it), DTDs refused, bounded nodes and depth.
pub(crate) fn parse_xml_bounded(xml: &str) -> Option<roxmltree::Document<'_>> {
    let xml = xml.trim_start_matches(js::is_js_whitespace);
    // roxmltree's tokenizer recurses once per open element (parse_element -> parse_content), so the
    // depth must be refused before it parses: 50k nested elements overflow a 2 MiB thread stack.
    if xml_nesting_exceeds(xml.as_bytes(), MAX_XML_DEPTH) {
        return None;
    }
    let options = roxmltree::ParsingOptions { allow_dtd: false, nodes_limit: MAX_XML_NODES };
    roxmltree::Document::parse_with_options(xml, options).ok()
}

/// Whether the element nesting of `xml` goes past `limit`, scanned the way roxmltree's tokenizer
/// reads it: comments, CDATA, PIs and declarations hold no elements; attribute values are quoted and
/// cannot contain `<` (roxmltree errors there, so stopping the count early is safe); `/>` closes
/// the element it opened. Iterative and linear, so hostile input cannot recurse.
fn xml_nesting_exceeds(xml: &[u8], limit: usize) -> bool {
    fn skip_past(xml: &[u8], from: usize, end: &[u8]) -> usize {
        xml[from..].windows(end.len()).position(|window| window == end).map_or(xml.len(), |at| from + at + end.len())
    }
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < xml.len() {
        if xml[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &xml[i..];
        if rest.starts_with(b"<!--") {
            i = skip_past(xml, i + 4, b"-->");
        } else if rest.starts_with(b"<![CDATA[") {
            i = skip_past(xml, i + 9, b"]]>");
        } else if rest.starts_with(b"<?") {
            i = skip_past(xml, i + 2, b"?>");
        } else if rest.starts_with(b"<!") {
            i = skip_past(xml, i + 2, b">");
        } else if rest.starts_with(b"</") {
            depth = depth.saturating_sub(1);
            i = skip_past(xml, i + 2, b">");
        } else {
            // Start tag: walk to its `>` past quoted attribute values.
            let mut j = i + 1;
            let mut quote = None;
            let mut empty = false;
            while j < xml.len() {
                let byte = xml[j];
                match quote {
                    Some(q) if byte == q => quote = None,
                    Some(_) => {}
                    None if byte == b'"' || byte == b'\'' => quote = Some(byte),
                    None if byte == b'>' => {
                        empty = xml[j - 1] == b'/';
                        break;
                    }
                    None => {}
                }
                j += 1;
            }
            if !empty {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            i = j + 1;
        }
    }
    false
}

/// Why an import failed. Display is what the toast shows; no variant carries file content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferError {
    /// `Error("wrong_passphrase")`: shown as `configExport.wrongPassphrase`.
    WrongPassphrase,
    /// An encrypted file reached the parser without a passphrase.
    PassphraseRequired,
    InvalidJson,
    InvalidNavicat,
    InvalidDbeaver,
    /// The 1-based entry of a DBX file that is not a connection.
    InvalidConnection(usize),
    TooLarge,
    Unreadable,
    /// `DATAGRIP_IMPORT_MISSING_DATASOURCES`: shown as `configExport.importDatagripSelectFiles`.
    DatagripMissingDataSources,
}

impl TransferError {
    /// The i18n key the UI shows instead of the library text, where Vue translates the error.
    pub fn i18n_key(&self) -> Option<&'static str> {
        match self {
            TransferError::WrongPassphrase => Some("configExport.wrongPassphrase"),
            TransferError::DatagripMissingDataSources => Some("configExport.importDatagripSelectFiles"),
            _ => None,
        }
    }
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransferError::WrongPassphrase => f.write_str("wrong_passphrase"),
            TransferError::PassphraseRequired => f.write_str("passphrase_required"),
            TransferError::InvalidJson => f.write_str("Invalid JSON file"),
            TransferError::InvalidNavicat => f.write_str("Invalid Navicat connection file"),
            TransferError::InvalidDbeaver => f.write_str("Invalid DBeaver import payload"),
            TransferError::InvalidConnection(entry) => write!(f, "Invalid connection entry {entry}"),
            TransferError::TooLarge => f.write_str("The file is too large to import"),
            TransferError::Unreadable => f.write_str("The file could not be read"),
            TransferError::DatagripMissingDataSources => f.write_str(
                "Select dataSources.xml (required); optionally dataSources.local.xml and db-forest-config.xml",
            ),
        }
    }
}

impl std::error::Error for TransferError {}

/// The connections and sidebar layout a DBeaver or DataGrip file yields.
pub struct ImportResult {
    pub connections: Vec<ConnectionConfig>,
    pub layout: Option<SidebarLayout>,
}

/// `ConnectionConfigBundle` (connectionConfigTransfer.ts:6-10).
#[derive(Clone, Default)]
pub struct ConnectionBundle {
    pub connections: Vec<ConnectionConfig>,
    pub layout: Option<SidebarLayout>,
    pub tunnel_profiles: Vec<TransportLayerConfig>,
    /// The imported ids whose file says `connect_timeout_inherit` / `query_timeout_inherit` is true:
    /// `(connect, query)`. `ConnectionConfig` has no such fields (GPUI keeps the choice in the editor
    /// settings), so the flags travel beside it.
    pub timeout_inherit: HashMap<String, (bool, bool)>,
}

/// Counts only: the connections hold passwords.
impl fmt::Debug for ConnectionBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionBundle")
            .field("connections", &self.connections.len())
            .field("layout", &self.layout.is_some())
            .field("tunnel_profiles", &self.tunnel_profiles.len())
            .finish()
    }
}

/// Counts only: the connections hold passwords.
impl fmt::Debug for ImportResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportResult")
            .field("connections", &self.connections.len())
            .field("layout", &self.layout.is_some())
            .finish()
    }
}

impl From<ImportResult> for ConnectionBundle {
    fn from(result: ImportResult) -> Self {
        ConnectionBundle { connections: result.connections, layout: result.layout, ..ConnectionBundle::default() }
    }
}

/// The source picked in the Import menu (`ImportSource`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportSource {
    Dbx,
    Navicat,
    Dbeaver,
    Datagrip,
}

impl ImportSource {
    /// The `sidebar.import*` key of the menu entry.
    pub fn menu_key(self) -> &'static str {
        match self {
            ImportSource::Dbx => "sidebar.importDbx",
            ImportSource::Navicat => "sidebar.importNavicat",
            ImportSource::Dbeaver => "sidebar.importDbeaver",
            ImportSource::Datagrip => "sidebar.importDatagrip",
        }
    }

    /// `readImportFile`'s dialog filters: the file kinds (`importFileFilters`).
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            ImportSource::Dbx | ImportSource::Dbeaver => &["json"],
            ImportSource::Navicat => &["ncx", "xml"],
            ImportSource::Datagrip => &["xml"],
        }
    }

    /// `multiple` of the dialog: DataGrip picks up to three files.
    pub fn multiple(self) -> bool {
        self == ImportSource::Datagrip
    }
}

/// What `readImportFile` returns: the text to parse, and whether it is an encrypted DBX file.
/// A plain DBX file holds passwords, so the content never reaches `Debug`.
#[derive(Clone)]
pub struct ImportFile {
    pub content: String,
    pub encrypted: bool,
}

impl fmt::Debug for ImportFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportFile").field("bytes", &self.content.len()).field("encrypted", &self.encrypted).finish()
    }
}

// ---------------------------------------------------------------- reading the picked files

fn read_bounded(path: &Path) -> Result<Vec<u8>, TransferError> {
    let file = std::fs::File::open(path).map_err(|_| TransferError::Unreadable)?;
    let metadata = file.metadata().map_err(|_| TransferError::Unreadable)?;
    if !metadata.is_file() {
        return Err(TransferError::Unreadable);
    }
    if metadata.len() > MAX_IMPORT_BYTES {
        return Err(TransferError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1).read_to_end(&mut bytes).map_err(|_| TransferError::Unreadable)?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(TransferError::TooLarge);
    }
    Ok(bytes)
}

fn read_text(path: &Path) -> Result<String, TransferError> {
    String::from_utf8(read_bounded(path)?).map_err(|_| TransferError::Unreadable)
}

/// `siblingCredentialsPath`: DBeaver's `credentials-config*.json` next to `data-sources*.json`.
fn sibling_credentials_path(path: &Path) -> PathBuf {
    let file_name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let credentials = match file_name.strip_prefix("data-sources-") {
        Some(rest) => format!("credentials-config-{rest}"),
        None => "credentials-config.json".to_string(),
    };
    path.with_file_name(credentials)
}

/// `readImportFile(source)` for the picked `paths`: `None` for an empty pick (a cancelled panel).
///
/// - DBX / Navicat: the file text; a file starting with `<` is XML, anything else must be JSON and
///   is encrypted when it has the `dbx-encrypted` shape.
/// - DBeaver: `data-sources.json` plus the sibling credentials file (missing or unreadable reads
///   as none), packed as a `dbeaver-import` payload.
/// - DataGrip: `dataSources.xml` (required), `dataSources.local.xml`, `db-forest-config.xml`,
///   packed as a `datagrip-import` payload.
pub fn read_import_file(source: ImportSource, paths: &[PathBuf]) -> Result<Option<ImportFile>, TransferError> {
    let Some(first) = paths.first() else { return Ok(None) };
    match source {
        ImportSource::Dbeaver => {
            let data_sources = read_text(first)?;
            let credentials = read_bounded(&sibling_credentials_path(first)).map(|bytes| BASE64.encode(bytes));
            let content = json!({
                "format": "dbeaver-import",
                "dataSources": data_sources,
                "credentialsBase64": credentials.unwrap_or_default(),
            });
            Ok(Some(ImportFile { content: content.to_string(), encrypted: false }))
        }
        ImportSource::Datagrip => {
            let names: Vec<String> = paths.iter().map(|path| path.to_string_lossy().into_owned()).collect();
            let files = match_datagrip_import_files(&names)?;
            let data_sources = read_text(Path::new(files.data_sources))?;
            let local = files.local.map(|path| read_text(Path::new(path))).transpose()?.unwrap_or_default();
            let forest = files.forest.map(|path| read_text(Path::new(path))).transpose()?.unwrap_or_default();
            let content = json!({
                "format": "datagrip-import",
                "dataSources": data_sources,
                "dataSourcesLocal": local,
                "dbForestConfig": forest,
            });
            Ok(Some(ImportFile { content: content.to_string(), encrypted: false }))
        }
        ImportSource::Dbx | ImportSource::Navicat => {
            let content = read_text(first)?;
            if content.trim_start_matches(js::is_js_whitespace).starts_with('<') {
                return Ok(Some(ImportFile { content, encrypted: false }));
            }
            let parsed: Value = serde_json::from_str(&content).map_err(|_| TransferError::InvalidJson)?;
            let encrypted = is_encrypted_config(&parsed);
            Ok(Some(ImportFile { content, encrypted }))
        }
    }
}

// ---------------------------------------------------------------------- parsing the content

/// `parseConnectionsImport(content, passphrase)`.
///
/// - No passphrase and a `<` start: a Navicat file.
/// - No passphrase: a DataGrip or DBeaver payload, else DBX JSON (`parseConnectionConfigObject`).
/// - A passphrase: the encrypted DBX file, decrypted first (a wrong passphrase is
///   [`TransferError::WrongPassphrase`]).
///
/// An encrypted file without a passphrase is [`TransferError::PassphraseRequired`] (Vue would read
/// it as a bundle without connections; its UI never gets here).
///
/// Heavy (PBKDF2): run it on `services::runtime()`. The passphrase is only borrowed.
pub fn parse_import(content: &str, passphrase: Option<&str>) -> Result<ConnectionBundle, TransferError> {
    if content.len() as u64 > MAX_IMPORT_BYTES {
        return Err(TransferError::TooLarge);
    }
    let passphrase = passphrase.filter(|passphrase| !passphrase.is_empty());
    let Some(passphrase) = passphrase else {
        if content.trim_start_matches(js::is_js_whitespace).starts_with('<') {
            let connections = navicat::parse_navicat_connections(content)?;
            return Ok(ConnectionBundle { connections, ..ConnectionBundle::default() });
        }
        if is_datagrip_import_payload(content) {
            let payload = datagrip::datagrip_payload(content)?;
            return Ok(datagrip::parse_datagrip_import(&payload)?.into());
        }
        if is_dbeaver_import_payload(content) {
            return Ok(dbeaver::parse_dbeaver_import(content)?.into());
        }
        let value: Value = serde_json::from_str(content).map_err(|_| TransferError::InvalidJson)?;
        if is_encrypted_config(&value) {
            return Err(TransferError::PassphraseRequired);
        }
        return parse_connection_config_object(&value);
    };
    let payload: Value = serde_json::from_str(content).map_err(|_| TransferError::InvalidJson)?;
    let plaintext = decrypt_config(&payload, passphrase)?;
    let value: Value = serde_json::from_str(&plaintext).map_err(|_| TransferError::InvalidJson)?;
    parse_connection_config_object(&value)
}

/// `parseConnectionConfigObject`: a bare array of connections, the legacy `dbx-config` object, or
/// the bundle object (connections, layout, tunnel profiles). Anything else has no connections.
pub fn parse_connection_config_object(value: &Value) -> Result<ConnectionBundle, TransferError> {
    let read_connections =
        |items: &Vec<Value>| -> Result<(Vec<ConnectionConfig>, HashMap<String, (bool, bool)>), TransferError> {
            let mut configs = Vec::with_capacity(items.len());
            let mut inherit = HashMap::new();
            for (index, item) in items.iter().enumerate() {
                // serde's message can quote a value (a password): only the entry number is reported.
                let config: ConnectionConfig =
                    serde_json::from_value(item.clone()).map_err(|_| TransferError::InvalidConnection(index + 1))?;
                let flag = |key: &str| item.get(key) == Some(&Value::Bool(true));
                if flag("connect_timeout_inherit") || flag("query_timeout_inherit") {
                    inherit.insert(config.id.clone(), (flag("connect_timeout_inherit"), flag("query_timeout_inherit")));
                }
                configs.push(config);
            }
            Ok((configs, inherit))
        };
    match value {
        Value::Array(items) => {
            let (connections, timeout_inherit) = read_connections(items)?;
            Ok(ConnectionBundle { connections, timeout_inherit, ..ConnectionBundle::default() })
        }
        Value::Object(object) => {
            let Some(Value::Array(items)) = object.get("connections") else { return Ok(ConnectionBundle::default()) };
            let (connections, timeout_inherit) = read_connections(items)?;
            if object.get("format") == Some(&json!("dbx-config")) {
                return Ok(ConnectionBundle { connections, timeout_inherit, ..ConnectionBundle::default() });
            }
            let layout = object
                .get("layout")
                .filter(|layout| ["groups", "order"].iter().all(|key| layout.get(*key).is_some_and(common::truthy)));
            let tunnel_profiles = match object.get("tunnelProfiles") {
                Some(Value::Array(profiles)) => {
                    profiles.iter().filter_map(|profile| serde_json::from_value(profile.clone()).ok()).collect()
                }
                _ => Vec::new(),
            };
            Ok(ConnectionBundle {
                connections,
                layout: layout.map(|layout| SidebarLayout::from_value(Some(layout))),
                tunnel_profiles,
                timeout_inherit,
            })
        }
        _ => Ok(ConnectionBundle::default()),
    }
}

/// `selectConnectionConfigBundle`: only the `selected` connections (all when `None`), their layout
/// pruned to them, and only the tunnel profiles they reference.
pub fn select_bundle(bundle: &ConnectionBundle, selected: Option<&[String]>) -> ConnectionBundle {
    let wanted: Option<HashSet<&str>> =
        selected.map(|ids| ids.iter().map(String::as_str).filter(|id| !id.is_empty()).collect());
    let connections: Vec<ConnectionConfig> = bundle
        .connections
        .iter()
        .filter(|connection| wanted.as_ref().is_none_or(|wanted| wanted.contains(connection.id.as_str())))
        .cloned()
        .collect();
    let ids: Vec<String> = connections.iter().map(|connection| connection.id.clone()).collect();
    let layout = bundle.layout.as_ref().map(|layout| layout.filter_by_connection_ids(&ids));
    let referenced: HashSet<&str> = connections
        .iter()
        .flat_map(|connection| connection.transport_layers.iter())
        .map(TransportLayerConfig::profile_id)
        .filter(|id| !id.is_empty())
        .collect();
    let mut seen = HashSet::new();
    let tunnel_profiles = bundle
        .tunnel_profiles
        .iter()
        .filter(|profile| referenced.contains(profile.id()) && seen.insert(profile.id().to_string()))
        .cloned()
        .collect();
    let timeout_inherit = bundle
        .timeout_inherit
        .iter()
        .filter(|(id, _)| ids.contains(id))
        .map(|(id, flags)| (id.clone(), *flags))
        .collect();
    ConnectionBundle { connections, layout, tunnel_profiles, timeout_inherit }
}
