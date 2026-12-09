//! Runtime-independent plugin contracts for Tide.
//!
//! This crate defines **types only**: plugin identity, manifests, the
//! capability vocabulary, and the contribution shapes (commands, keymaps,
//! event subscriptions) a plugin may declare. There is deliberately **no
//! scripting runtime** here yet (Lua/WASM/etc. is deferred; see
//! `docs/architecture/plugin-contract.md`), and no provider or terminal
//! types leak through this API.
//!
//! A manifest is a *declaration of intent*, not a security boundary: a
//! plugin may write any capabilities it likes into its manifest. Only the
//! host (see `tide-plugin-host`) decides what is actually granted, and it
//! must check every operation against its own grants.

#![forbid(unsafe_code)]

use std::fmt;
use std::str::FromStr;

/// Errors returned by plugin-contract constructors and validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PluginApiError {
    /// Plugin id was empty or whitespace-only.
    #[error("plugin id must not be empty")]
    EmptyPluginId,
    /// Plugin id contained characters outside `[A-Za-z0-9._-]`.
    #[error("invalid plugin id {value:?}: allowed characters are A-Z, a-z, 0-9, '.', '_' and '-'")]
    InvalidPluginId {
        /// The offending id.
        value: String,
    },
    /// Plugin display name was empty or whitespace-only.
    #[error("plugin name must not be empty")]
    EmptyPluginName,
    /// Plugin version was empty or whitespace-only.
    #[error("plugin version must not be empty")]
    EmptyPluginVersion,
    /// Command contribution id was empty or whitespace-only.
    #[error("command id must not be empty")]
    EmptyCommandId,
    /// Command contribution title was empty or whitespace-only.
    #[error("command title must not be empty")]
    EmptyCommandTitle,
    /// Keymap contribution key chord was empty or whitespace-only.
    #[error("keymap key must not be empty")]
    EmptyKeymapKey,
    /// Keymap contribution target command was empty or whitespace-only.
    #[error("keymap command must not be empty")]
    EmptyKeymapCommand,
}

fn is_valid_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Stable plugin identifier, e.g. `com.example.word-count`.
///
/// Use [`PluginId::new`] to construct a validated id. Note that serde
/// deserialization constructs the inner string directly, so deserialized
/// manifests must be re-checked with [`PluginManifest::validate`] (the
/// host does this) before trust is placed in them.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct PluginId(String);

impl PluginId {
    /// Constructs a validated plugin id.
    ///
    /// # Errors
    ///
    /// Returns [`PluginApiError::EmptyPluginId`] for an empty/whitespace id
    /// and [`PluginApiError::InvalidPluginId`] for characters outside
    /// `[A-Za-z0-9._-]`.
    pub fn new(value: impl Into<String>) -> Result<Self, PluginApiError> {
        let value = value.into();
        let id = Self(value);
        id.validate()?;
        Ok(id)
    }

    /// Re-checks an id that may have come from deserialization.
    ///
    /// # Errors
    ///
    /// Same errors as [`PluginId::new`].
    pub fn validate(&self) -> Result<(), PluginApiError> {
        if self.0.trim().is_empty() {
            return Err(PluginApiError::EmptyPluginId);
        }
        if !is_valid_id(&self.0) {
            return Err(PluginApiError::InvalidPluginId {
                value: self.0.clone(),
            });
        }
        Ok(())
    }

    /// The id as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PluginId {
    type Err = PluginApiError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s.to_owned())
    }
}

/// Plugin version string, treated as opaque by Tide (no semver parsing;
/// runtime selection is deferred).
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct PluginVersion(String);

impl PluginVersion {
    /// Constructs a version from a non-empty string.
    ///
    /// # Errors
    ///
    /// Returns [`PluginApiError::EmptyPluginVersion`] for an
    /// empty/whitespace version.
    pub fn new(value: impl Into<String>) -> Result<Self, PluginApiError> {
        let version = Self(value.into());
        version.validate()?;
        Ok(version)
    }

    /// Re-checks a version that may have come from deserialization.
    ///
    /// # Errors
    ///
    /// Returns [`PluginApiError::EmptyPluginVersion`] when empty.
    pub fn validate(&self) -> Result<(), PluginApiError> {
        if self.0.trim().is_empty() {
            return Err(PluginApiError::EmptyPluginVersion);
        }
        Ok(())
    }

    /// The version as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PluginVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PluginVersion {
    type Err = PluginApiError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s.to_owned())
    }
}

/// Who a plugin is: its stable id, display name, and version.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginIdentity {
    /// Stable plugin identifier.
    pub id: PluginId,
    /// Human-readable display name.
    pub name: String,
    /// Plugin version (opaque string).
    pub version: PluginVersion,
}

impl PluginIdentity {
    /// Creates an identity from already-validated parts.
    pub fn new(id: PluginId, name: impl Into<String>, version: PluginVersion) -> Self {
        Self {
            id,
            name: name.into(),
            version,
        }
    }

    /// Validates the identity.
    ///
    /// # Errors
    ///
    /// Returns the first problem found: id, then name, then version.
    pub fn validate(&self) -> Result<(), PluginApiError> {
        self.id.validate()?;
        if self.name.trim().is_empty() {
            return Err(PluginApiError::EmptyPluginName);
        }
        self.version.validate()
    }
}

/// A capability a plugin may request and the host may grant.
///
/// This is the complete, minimal vocabulary for now. Adding a variant is a
/// contract change: it needs host enforcement and integrator sign-off, not
/// just a manifest that names it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Read the contents of open buffers.
    ReadBuffer,
    /// Modify open buffers.
    WriteBuffer,
    /// Read files inside the workspace.
    ReadWorkspace,
    /// Write files inside the workspace.
    WriteWorkspace,
    /// Read the system clipboard.
    ClipboardRead,
    /// Write to the system clipboard.
    ClipboardWrite,
    /// Run an external command.
    RunCommand,
    /// Show a user-visible notification.
    ShowNotification,
}

impl Capability {
    /// All capabilities, in declaration order.
    pub const ALL: [Capability; 8] = [
        Capability::ReadBuffer,
        Capability::WriteBuffer,
        Capability::ReadWorkspace,
        Capability::WriteWorkspace,
        Capability::ClipboardRead,
        Capability::ClipboardWrite,
        Capability::RunCommand,
        Capability::ShowNotification,
    ];

    /// Stable snake-case name, matching the serde representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Capability::ReadBuffer => "read_buffer",
            Capability::WriteBuffer => "write_buffer",
            Capability::ReadWorkspace => "read_workspace",
            Capability::WriteWorkspace => "write_workspace",
            Capability::ClipboardRead => "clipboard_read",
            Capability::ClipboardWrite => "clipboard_write",
            Capability::RunCommand => "run_command",
            Capability::ShowNotification => "show_notification",
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A plugin manifest: the plugin's identity plus the capabilities it
/// *requests*.
///
/// Requesting is not receiving. The host compares
/// [`PluginManifest::requested_capabilities`] against its own grants; see
/// `tide-plugin-host`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginManifest {
    /// The plugin's identity.
    pub identity: PluginIdentity,
    /// Capabilities the plugin asks for. May contain duplicates if built by
    /// hand; host checks treat this as a set.
    #[serde(default)]
    pub requested_capabilities: Vec<Capability>,
}

impl PluginManifest {
    /// Creates a manifest requesting no capabilities.
    pub fn new(identity: PluginIdentity) -> Self {
        Self {
            identity,
            requested_capabilities: Vec::new(),
        }
    }

    /// Adds a requested capability (no-op if already requested).
    pub fn with_capability(mut self, capability: Capability) -> Self {
        if !self.requested_capabilities.contains(&capability) {
            self.requested_capabilities.push(capability);
        }
        self
    }

    /// The plugin's stable id.
    pub fn id(&self) -> &PluginId {
        &self.identity.id
    }

    /// Whether the manifest requests `capability`.
    pub fn requests(&self, capability: Capability) -> bool {
        self.requested_capabilities.contains(&capability)
    }

    /// Validates the identity part of the manifest.
    ///
    /// # Errors
    ///
    /// Returns the first [`PluginApiError`] from identity validation.
    /// Capability *grants* are not checked here — that is the host's job.
    pub fn validate(&self) -> Result<(), PluginApiError> {
        self.identity.validate()
    }
}

/// A command contributed by a plugin to Tide's command surface.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CommandContribution {
    /// Stable command id, e.g. `wordcount.count`.
    pub id: String,
    /// Human-readable title shown in command palettes/menus.
    pub title: String,
    /// Optional longer description. Empty when unset.
    #[serde(default)]
    pub description: String,
    /// Capability required to run this command, if any. `None` means the
    /// command needs no capability grant (host still validates the
    /// manifest).
    #[serde(default)]
    pub required_capability: Option<Capability>,
}

impl CommandContribution {
    /// Creates a command contribution requiring no capability.
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: String::new(),
            required_capability: None,
        }
    }

    /// Validates id and title.
    ///
    /// # Errors
    ///
    /// Returns [`PluginApiError::EmptyCommandId`] or
    /// [`PluginApiError::EmptyCommandTitle`].
    pub fn validate(&self) -> Result<(), PluginApiError> {
        if self.id.trim().is_empty() {
            return Err(PluginApiError::EmptyCommandId);
        }
        if self.title.trim().is_empty() {
            return Err(PluginApiError::EmptyCommandTitle);
        }
        Ok(())
    }
}

/// A keybinding contributed by a plugin: a key chord invoking one of its
/// commands. `key` is an opaque chord string (e.g. `ctrl+k`) interpreted by
/// the host's keymap layer, which does not exist yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeymapContribution {
    /// Key chord string.
    pub key: String,
    /// Id of the command to invoke (a [`CommandContribution::id`]).
    pub command: String,
}

impl KeymapContribution {
    /// Validates key and target command.
    ///
    /// # Errors
    ///
    /// Returns [`PluginApiError::EmptyKeymapKey`] or
    /// [`PluginApiError::EmptyKeymapCommand`].
    pub fn validate(&self) -> Result<(), PluginApiError> {
        if self.key.trim().is_empty() {
            return Err(PluginApiError::EmptyKeymapKey);
        }
        if self.command.trim().is_empty() {
            return Err(PluginApiError::EmptyKeymapCommand);
        }
        Ok(())
    }
}

/// Editor/workspace events a plugin may subscribe to. Names are contract
/// strings only; there is no event runtime yet.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A buffer was opened.
    BufferOpened,
    /// A buffer's contents changed.
    BufferModified,
    /// A buffer was saved.
    BufferSaved,
    /// A buffer was closed.
    BufferClosed,
}

impl EventKind {
    /// Stable snake-case name, matching the serde representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            EventKind::BufferOpened => "buffer_opened",
            EventKind::BufferModified => "buffer_modified",
            EventKind::BufferSaved => "buffer_saved",
            EventKind::BufferClosed => "buffer_closed",
        }
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A subscription to one kind of event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EventSubscription {
    /// The event to subscribe to.
    pub event: EventKind,
}

/// The declarative contributions a plugin ships: commands, keymaps, and
/// event subscriptions. No code runs yet; the host decides what (if
/// anything) of this is registered.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginContributions {
    /// Commands contributed by the plugin.
    #[serde(default)]
    pub commands: Vec<CommandContribution>,
    /// Keybindings contributed by the plugin.
    #[serde(default)]
    pub keymaps: Vec<KeymapContribution>,
    /// Events the plugin subscribes to.
    #[serde(default)]
    pub event_subscriptions: Vec<EventSubscription>,
}

impl PluginContributions {
    /// Validates every command and keymap contribution (event
    /// subscriptions carry no invalid state).
    ///
    /// # Errors
    ///
    /// Returns the first validation error encountered.
    pub fn validate(&self) -> Result<(), PluginApiError> {
        for command in &self.commands {
            command.validate()?;
        }
        for keymap in &self.keymaps {
            keymap.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> PluginIdentity {
        PluginIdentity::new(
            PluginId::new("com.example.wordcount").expect("valid id"),
            "Word Count",
            PluginVersion::new("1.2.3").expect("valid version"),
        )
    }

    #[test]
    fn plugin_id_accepts_documented_charset() {
        for ok in ["a", "word-count", "com.example.word_count", "A1._-z"] {
            assert!(PluginId::new(ok).is_ok(), "{ok}");
            assert_eq!(
                PluginId::from_str(ok).expect("parse"),
                PluginId::new(ok).expect("new")
            );
        }
    }

    #[test]
    fn plugin_id_rejects_empty_and_bad_characters() {
        assert_eq!(PluginId::new(""), Err(PluginApiError::EmptyPluginId));
        assert_eq!(PluginId::new("  "), Err(PluginApiError::EmptyPluginId));
        for bad in ["has space", "slash/id", "colon:id", "émoji"] {
            assert!(
                matches!(
                    PluginId::new(bad),
                    Err(PluginApiError::InvalidPluginId { .. })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn plugin_version_rejects_empty() {
        assert_eq!(
            PluginVersion::new(""),
            Err(PluginApiError::EmptyPluginVersion)
        );
        assert_eq!(
            PluginVersion::new("  ").unwrap_err(),
            PluginApiError::EmptyPluginVersion
        );
        assert_eq!(PluginVersion::new("0.1.0").expect("ok").as_str(), "0.1.0");
    }

    #[test]
    fn identity_validation_reports_first_problem() {
        let bad_name = PluginIdentity::new(
            PluginId::new("ok.id").expect("id"),
            "  ",
            PluginVersion::new("1").expect("v"),
        );
        assert_eq!(bad_name.validate(), Err(PluginApiError::EmptyPluginName));
        assert_eq!(identity().validate(), Ok(()));
    }

    #[test]
    fn manifest_starts_with_no_capabilities_and_dedupes_requests() {
        let manifest = PluginManifest::new(identity())
            .with_capability(Capability::ReadBuffer)
            .with_capability(Capability::ReadBuffer)
            .with_capability(Capability::ShowNotification);
        assert_eq!(
            manifest.requested_capabilities,
            vec![Capability::ReadBuffer, Capability::ShowNotification]
        );
        assert!(manifest.requests(Capability::ReadBuffer));
        assert!(!manifest.requests(Capability::RunCommand));
        assert_eq!(manifest.id().as_str(), "com.example.wordcount");
    }

    #[test]
    fn manifest_with_empty_name_fails_validation() {
        let manifest = PluginManifest::new(PluginIdentity::new(
            PluginId::new("ok.id").expect("id"),
            "",
            PluginVersion::new("1").expect("v"),
        ));
        assert_eq!(manifest.validate(), Err(PluginApiError::EmptyPluginName));
    }

    #[test]
    fn capability_names_are_stable_and_unique() {
        assert_eq!(Capability::ALL.len(), 8);
        let mut names: Vec<&str> = Capability::ALL.iter().map(Capability::as_str).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Capability::ALL.len());
        assert_eq!(Capability::RunCommand.to_string(), "run_command");
        assert_eq!(Capability::ClipboardRead.as_str(), "clipboard_read");
    }

    #[test]
    fn command_and_keymap_validation() {
        assert_eq!(
            CommandContribution::new("", "Title").validate(),
            Err(PluginApiError::EmptyCommandId)
        );
        assert_eq!(
            CommandContribution::new("id", " ").validate(),
            Err(PluginApiError::EmptyCommandTitle)
        );
        assert_eq!(CommandContribution::new("id", "Title").validate(), Ok(()));
        assert_eq!(
            KeymapContribution {
                key: "".to_owned(),
                command: "id".to_owned()
            }
            .validate(),
            Err(PluginApiError::EmptyKeymapKey)
        );
        assert_eq!(
            KeymapContribution {
                key: "ctrl+k".to_owned(),
                command: " ".to_owned()
            }
            .validate(),
            Err(PluginApiError::EmptyKeymapCommand)
        );
    }

    #[test]
    fn contributions_default_to_empty_and_validate() {
        let empty = PluginContributions::default();
        assert_eq!(empty.validate(), Ok(()));
        let bad = PluginContributions {
            commands: vec![CommandContribution::new("", "Title")],
            ..PluginContributions::default()
        };
        assert_eq!(bad.validate(), Err(PluginApiError::EmptyCommandId));
    }

    #[test]
    fn event_kind_names_are_stable() {
        assert_eq!(EventKind::BufferOpened.as_str(), "buffer_opened");
        assert_eq!(EventKind::BufferSaved.to_string(), "buffer_saved");
    }
}
