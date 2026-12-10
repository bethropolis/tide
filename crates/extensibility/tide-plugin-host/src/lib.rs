//! Host-side capability enforcement for Tide plugins.
//!
//! **A manifest is not a security boundary.** Any plugin can write any
//! capabilities into its manifest (see `tide-plugin-api`); that self-
//! declaration grants nothing. The only thing that grants a capability is
//! an explicit entry in this host's grant table, made by the host/user —
//! never by the plugin.
//!
//! Enforcement rule, applied uniformly by [`PluginHost`]:
//!
//! > An operation requiring capability `C` for plugin `P` is allowed iff
//! > (a) `P`'s manifest *requests* `C`, **and** (b) the host has *granted*
//! > `C` to `P`.
//!
//! - (a) alone (manifest says so) → denied: the manifest is not trusted.
//! - (b) alone (host granted more than the plugin asked for) → denied:
//!   least privilege; an unrequested capability is never slid in silently.
//!
//! This crate is pure logic: no runtime, no I/O, and **no plugin code
//! execution**. It does keep an in-process registry
//! ([`PluginHost::register`]) so commands/event subscriptions can be
//! resolved and capability-checked ([`PluginHost::resolve_command`],
//! [`PluginHost::ensure_subscribed`]). When a scripting runtime
//! is eventually chosen, the host wrapper must route every privileged
//! operation through these checks.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use tide_plugin_api::{
    Capability, CommandContribution, EventKind, PluginApiError, PluginContributions, PluginId,
    PluginManifest,
};

/// Errors returned when the host denies an operation or a manifest.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CapabilityError {
    /// The manifest itself is malformed (see `PluginManifest::validate`).
    #[error("invalid plugin manifest: {0}")]
    InvalidManifest(#[from] PluginApiError),
    /// A command/keymap contribution is malformed.
    #[error("invalid plugin contribution: {0}")]
    InvalidContribution(PluginApiError),
    /// The host has not granted this capability to the plugin. This is the
    /// normal denial for a plugin that merely *asks* in its manifest.
    #[error("capability {capability} not granted to plugin {plugin}")]
    CapabilityNotGranted {
        /// Plugin that was denied.
        plugin: PluginId,
        /// Capability that was denied.
        capability: Capability,
    },
    /// The host granted the capability, but the manifest never requested
    /// it (least-privilege denial).
    #[error("capability {capability} was not requested by plugin {plugin}")]
    CapabilityNotRequested {
        /// Plugin that was denied.
        plugin: PluginId,
        /// Capability that was denied.
        capability: Capability,
    },
    /// [`PluginHost::authorize`] found requested capabilities with no grant.
    #[error("plugin {plugin} requested capabilities that were not granted: {missing:?}")]
    MissingCapabilities {
        /// Plugin whose manifest failed authorization.
        plugin: PluginId,
        /// Requested-but-ungranted capabilities, sorted and deduplicated.
        missing: Vec<Capability>,
    },
    /// Registration was attempted for an id that is already registered.
    #[error("plugin {plugin} is already registered")]
    AlreadyRegistered {
        /// Plugin that is already registered.
        plugin: PluginId,
    },
    /// No plugin with this id is registered.
    #[error("plugin {plugin} is not registered")]
    PluginNotRegistered {
        /// The unregistered plugin id.
        plugin: PluginId,
    },
    /// The registered plugin contributes no command with this id.
    #[error("plugin {plugin} contributes no command {command:?}")]
    CommandNotFound {
        /// Plugin that was looked up.
        plugin: PluginId,
        /// Command id that was not found.
        command: String,
    },
    /// The registered plugin does not subscribe to this event.
    #[error("plugin {plugin} does not subscribe to event {event}")]
    EventNotSubscribed {
        /// Plugin that was checked.
        plugin: PluginId,
        /// Event it does not subscribe to.
        event: EventKind,
    },
}

impl CapabilityError {
    /// Plugin this error is about, when it carries one. Every variant
    /// except the two wrapping a [`PluginApiError`] (`InvalidManifest`,
    /// `InvalidContribution` — those name a field, not a plugin) does.
    #[must_use]
    pub fn plugin_id(&self) -> Option<&PluginId> {
        match self {
            CapabilityError::CapabilityNotGranted { plugin, .. }
            | CapabilityError::CapabilityNotRequested { plugin, .. }
            | CapabilityError::MissingCapabilities { plugin, .. }
            | CapabilityError::AlreadyRegistered { plugin }
            | CapabilityError::PluginNotRegistered { plugin }
            | CapabilityError::CommandNotFound { plugin, .. }
            | CapabilityError::EventNotSubscribed { plugin, .. } => Some(plugin),
            CapabilityError::InvalidManifest(_) | CapabilityError::InvalidContribution(_) => None,
        }
    }
}

/// A plugin accepted by [`PluginHost::register`]: its validated manifest
/// plus the contributions the host may resolve. In-process and typed
/// only — no plugin code is executed by registration or lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPlugin {
    manifest: PluginManifest,
    contributions: PluginContributions,
}

impl RegisteredPlugin {
    /// The plugin's validated manifest.
    #[must_use]
    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// The plugin's contributions.
    #[must_use]
    pub fn contributions(&self) -> &PluginContributions {
        &self.contributions
    }

    /// The plugin's stable id.
    #[must_use]
    pub fn id(&self) -> &PluginId {
        self.manifest.id()
    }
}

/// Host-side grant table and plugin registry.
///
/// Grants are keyed by plugin id and owned by the host. Plugins cannot
/// mutate this table; only host code (driven by user configuration) calls
/// [`PluginHost::grant`] / [`PluginHost::revoke`].
#[derive(Debug, Clone, Default)]
pub struct PluginHost {
    grants: BTreeMap<PluginId, BTreeSet<Capability>>,
    registry: BTreeMap<PluginId, RegisteredPlugin>,
}

impl PluginHost {
    /// Creates a host with no grants: every plugin starts denied.
    pub fn new() -> Self {
        Self::default()
    }

    /// Grants `capability` to `plugin_id`. Idempotent.
    ///
    /// This is a host-side decision (from user configuration or policy);
    /// a manifest can never cause this to happen by itself.
    pub fn grant(&mut self, plugin_id: &PluginId, capability: Capability) {
        self.grants
            .entry(plugin_id.clone())
            .or_default()
            .insert(capability);
    }

    /// Grants every capability in `capabilities` to `plugin_id`.
    /// Granting an empty iterator creates no entry.
    pub fn grant_many(
        &mut self,
        plugin_id: &PluginId,
        capabilities: impl IntoIterator<Item = Capability>,
    ) {
        let capabilities: Vec<Capability> = capabilities.into_iter().collect();
        if !capabilities.is_empty() {
            self.grants
                .entry(plugin_id.clone())
                .or_default()
                .extend(capabilities);
        }
    }

    /// Revokes one capability. Returns `true` if it had been granted.
    /// Revoking the last capability drops the plugin's grant entry.
    pub fn revoke(&mut self, plugin_id: &PluginId, capability: Capability) -> bool {
        let (removed, became_empty) = match self.grants.get_mut(plugin_id) {
            Some(granted) => {
                let removed = granted.remove(&capability);
                (removed, granted.is_empty())
            }
            None => return false,
        };
        if became_empty {
            self.grants.remove(plugin_id);
        }
        removed
    }

    /// Revokes every grant for `plugin_id`. Returns `true` if the plugin
    /// had any grants (an empty entry, which this type no longer
    /// creates, would not count).
    pub fn revoke_all(&mut self, plugin_id: &PluginId) -> bool {
        self.grants
            .remove(plugin_id)
            .is_some_and(|granted| !granted.is_empty())
    }

    /// Capabilities currently granted to `plugin_id`, or `None` if the
    /// plugin has no grant entry. Borrows instead of cloning the set
    /// (the old API returned an owned `BTreeSet`).
    #[must_use]
    pub fn granted_capabilities(&self, plugin_id: &PluginId) -> Option<&BTreeSet<Capability>> {
        self.grants.get(plugin_id)
    }

    /// Whether the host grants `capability` to `plugin_id` — regardless of
    /// what any manifest says. This is the raw grant check; capability
    /// operations should normally go through
    /// [`PluginHost::check_capability`], which also requires the manifest
    /// to have requested the capability.
    pub fn is_granted(&self, plugin_id: &PluginId, capability: Capability) -> bool {
        self.grants
            .get(plugin_id)
            .is_some_and(|granted| granted.contains(&capability))
    }

    /// Capabilities the manifest requests that the host has **not** granted,
    /// sorted and deduplicated. Pure set logic: it does not validate the
    /// manifest — use [`PluginHost::authorize`] for the validating form.
    pub fn ungranted_requests(&self, manifest: &PluginManifest) -> Vec<Capability> {
        let mut missing: Vec<Capability> = manifest
            .requested_capabilities
            .iter()
            .copied()
            .filter(|capability| !self.is_granted(manifest.id(), *capability))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        missing
    }

    /// Authorizes a manifest for registration: the manifest must be valid
    /// and every capability it requests must be granted.
    ///
    /// A manifest requesting nothing always authorizes (once valid).
    ///
    /// # Errors
    ///
    /// [`CapabilityError::InvalidManifest`] for a malformed manifest, or
    /// [`CapabilityError::MissingCapabilities`] listing every
    /// requested-but-ungranted capability.
    pub fn authorize(&self, manifest: &PluginManifest) -> Result<(), CapabilityError> {
        manifest.validate()?;
        let missing = self.ungranted_requests(manifest);
        if missing.is_empty() {
            Ok(())
        } else {
            Err(CapabilityError::MissingCapabilities {
                plugin: manifest.id().clone(),
                missing,
            })
        }
    }

    /// Checks whether `manifest`'s plugin may perform an operation
    /// requiring `capability`, right now.
    ///
    /// Allowed iff the manifest requests `capability` **and** the host
    /// grants it. Denial reasons, in priority order: malformed manifest,
    /// not requested, not granted.
    ///
    /// # Errors
    ///
    /// Always returns the denial reason on `Err`; `Ok(())` is the only
    /// allow path.
    pub fn check_capability(
        &self,
        manifest: &PluginManifest,
        capability: Capability,
    ) -> Result<(), CapabilityError> {
        manifest.validate()?;
        self.require_requested_and_granted(manifest, capability)
    }

    /// Checks whether `manifest`'s plugin may run `command`.
    ///
    /// The manifest and the command must both be well-formed. If the
    /// command declares a [`CommandContribution::required_capability`],
    /// it is checked exactly like [`PluginHost::check_capability`];
    /// commands with no required capability need no grant.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::InvalidManifest`],
    /// [`CapabilityError::InvalidContribution`], or a capability denial.
    pub fn check_command(
        &self,
        manifest: &PluginManifest,
        command: &CommandContribution,
    ) -> Result<(), CapabilityError> {
        manifest.validate()?;
        command
            .validate()
            .map_err(CapabilityError::InvalidContribution)?;
        match command.required_capability {
            Some(capability) => self.require_requested_and_granted(manifest, capability),
            None => Ok(()),
        }
    }

    /// Registers `manifest` + `contributions` for dispatch.
    ///
    /// Registration is the host's decision, re-checked here in full:
    /// the manifest must validate and be authorized (every requested
    /// capability granted), contributions must validate, keymaps must
    /// reference contributed commands, and every capability a command
    /// requires must be both requested and granted. Nothing is stored
    /// on failure, and an already-registered id is not replaced.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::AlreadyRegistered`] for a duplicate id, plus
    /// the validation/authorization errors of
    /// [`PluginHost::authorize`] / [`PluginHost::check_command`].
    pub fn register(
        &mut self,
        manifest: PluginManifest,
        contributions: PluginContributions,
    ) -> Result<(), CapabilityError> {
        let plugin = manifest.id().clone();
        if self.registry.contains_key(&plugin) {
            return Err(CapabilityError::AlreadyRegistered { plugin });
        }
        self.authorize(&manifest)?;
        contributions
            .validate()
            .map_err(CapabilityError::InvalidContribution)?;
        contributions
            .validate_references()
            .map_err(CapabilityError::InvalidContribution)?;
        for command in &contributions.commands {
            self.check_command(&manifest, command)?;
        }
        self.registry.insert(
            plugin,
            RegisteredPlugin {
                manifest,
                contributions,
            },
        );
        Ok(())
    }

    /// Removes a registered plugin. Returns `true` if it was registered.
    /// Grants are untouched; use [`PluginHost::revoke_all`] for those.
    pub fn unregister(&mut self, plugin_id: &PluginId) -> bool {
        self.registry.remove(plugin_id).is_some()
    }

    /// Whether `plugin_id` is registered.
    #[must_use]
    pub fn is_registered(&self, plugin_id: &PluginId) -> bool {
        self.registry.contains_key(plugin_id)
    }

    /// Ids of all registered plugins, sorted by id.
    #[must_use]
    pub fn plugin_ids(&self) -> Vec<PluginId> {
        self.registry.keys().cloned().collect()
    }

    /// The registered plugin with `plugin_id`, if any.
    #[must_use]
    pub fn plugin(&self, plugin_id: &PluginId) -> Option<&RegisteredPlugin> {
        self.registry.get(plugin_id)
    }

    /// Resolves a command by plugin and command id, enforcing the
    /// command's required capability at lookup time (grants may have
    /// been revoked since registration). Renamed from
    /// `dispatch_command`: resolving a contribution runs no plugin
    /// code, and the old name implied execution.
    ///
    /// Returns the stored contribution; no plugin code runs.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::PluginNotRegistered`],
    /// [`CapabilityError::CommandNotFound`], or a capability denial.
    pub fn resolve_command<'a>(
        &'a self,
        plugin_id: &PluginId,
        command_id: &str,
    ) -> Result<&'a CommandContribution, CapabilityError> {
        let registered =
            self.registry
                .get(plugin_id)
                .ok_or_else(|| CapabilityError::PluginNotRegistered {
                    plugin: plugin_id.clone(),
                })?;
        let command = registered
            .contributions
            .command(command_id)
            .ok_or_else(|| CapabilityError::CommandNotFound {
                plugin: plugin_id.clone(),
                command: command_id.to_owned(),
            })?;
        self.check_command(&registered.manifest, command)?;
        Ok(command)
    }

    /// Plugins subscribed to `event`, sorted by plugin id.
    #[must_use]
    pub fn subscribers(&self, event: EventKind) -> Vec<PluginId> {
        self.registry
            .iter()
            .filter(|(_, registered)| registered.contributions.subscribes_to(event))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Checks that `plugin_id` is registered and subscribes to `event`.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::PluginNotRegistered`] or
    /// [`CapabilityError::EventNotSubscribed`].
    pub fn ensure_subscribed(
        &self,
        plugin_id: &PluginId,
        event: EventKind,
    ) -> Result<(), CapabilityError> {
        let registered =
            self.registry
                .get(plugin_id)
                .ok_or_else(|| CapabilityError::PluginNotRegistered {
                    plugin: plugin_id.clone(),
                })?;
        if registered.contributions.subscribes_to(event) {
            Ok(())
        } else {
            Err(CapabilityError::EventNotSubscribed {
                plugin: plugin_id.clone(),
                event,
            })
        }
    }

    fn require_requested_and_granted(
        &self,
        manifest: &PluginManifest,
        capability: Capability,
    ) -> Result<(), CapabilityError> {
        if !manifest.requests(capability) {
            return Err(CapabilityError::CapabilityNotRequested {
                plugin: manifest.id().clone(),
                capability,
            });
        }
        if !self.is_granted(manifest.id(), capability) {
            return Err(CapabilityError::CapabilityNotGranted {
                plugin: manifest.id().clone(),
                capability,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_plugin_api::{PluginIdentity, PluginVersion};

    fn plugin_id() -> PluginId {
        PluginId::new("com.example.wordcount").expect("valid id")
    }

    fn manifest_with(capabilities: &[Capability]) -> PluginManifest {
        let mut manifest = PluginManifest::new(PluginIdentity::new(
            plugin_id(),
            "Word Count",
            PluginVersion::new("1.0.0").expect("valid version"),
        ));
        manifest.requested_capabilities = capabilities.to_vec();
        manifest
    }

    #[test]
    fn granted_and_requested_is_allowed() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        assert_eq!(
            host.check_capability(&manifest, Capability::ReadBuffer),
            Ok(())
        );
        assert!(host.is_granted(&plugin_id(), Capability::ReadBuffer));
    }

    #[test]
    fn requested_but_not_granted_is_denied() {
        // The manifest alone is not a security boundary: asking in the
        // manifest grants nothing.
        let host = PluginHost::new();
        let manifest = manifest_with(&[Capability::RunCommand]);
        assert_eq!(
            host.check_capability(&manifest, Capability::RunCommand),
            Err(CapabilityError::CapabilityNotGranted {
                plugin: plugin_id(),
                capability: Capability::RunCommand,
            })
        );
    }

    #[test]
    fn granted_but_not_requested_is_denied() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::WriteBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        host.grant(&plugin_id(), Capability::ReadBuffer);
        assert_eq!(
            host.check_capability(&manifest, Capability::WriteBuffer),
            Err(CapabilityError::CapabilityNotRequested {
                plugin: plugin_id(),
                capability: Capability::WriteBuffer,
            })
        );
    }

    #[test]
    fn neither_requested_nor_granted_reports_not_requested() {
        let host = PluginHost::new();
        let manifest = manifest_with(&[]);
        assert_eq!(
            host.check_capability(&manifest, Capability::ClipboardRead),
            Err(CapabilityError::CapabilityNotRequested {
                plugin: plugin_id(),
                capability: Capability::ClipboardRead,
            })
        );
    }

    #[test]
    fn grants_are_per_plugin() {
        let mut host = PluginHost::new();
        let other = PluginId::new("com.example.other").expect("valid id");
        host.grant(&other, Capability::ReadBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        assert!(
            host.check_capability(&manifest, Capability::ReadBuffer)
                .is_err()
        );
        assert!(!host.is_granted(&plugin_id(), Capability::ReadBuffer));
        assert!(host.is_granted(&other, Capability::ReadBuffer));
    }

    #[test]
    fn revoke_takes_effect_immediately() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        assert_eq!(
            host.check_capability(&manifest, Capability::ReadBuffer),
            Ok(())
        );
        assert!(host.revoke(&plugin_id(), Capability::ReadBuffer));
        assert!(!host.revoke(&plugin_id(), Capability::ReadBuffer));
        assert!(
            host.check_capability(&manifest, Capability::ReadBuffer)
                .is_err()
        );
        // Revoking the only grant dropped the entry, so revoke_all
        // correctly reports there was nothing left to revoke.
        assert!(!host.revoke_all(&plugin_id()));
        host.grant(&plugin_id(), Capability::ReadBuffer);
        assert!(host.revoke_all(&plugin_id()));
        assert!(!host.revoke_all(&plugin_id()));
    }

    #[test]
    fn capability_error_plugin_id_covers_denials_not_wrappers() {
        let denied = CapabilityError::CapabilityNotGranted {
            plugin: plugin_id(),
            capability: Capability::ReadBuffer,
        };
        assert_eq!(denied.plugin_id(), Some(&plugin_id()));
        let wrapped = CapabilityError::InvalidManifest(PluginApiError::EmptyPluginName);
        assert_eq!(wrapped.plugin_id(), None);
    }

    #[test]
    fn revoke_all_clears_every_grant() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        host.grant(&plugin_id(), Capability::WriteBuffer);
        assert!(host.revoke_all(&plugin_id()));
        assert_eq!(host.granted_capabilities(&plugin_id()), None);
    }

    #[test]
    fn grant_many_and_granted_capabilities() {
        let mut host = PluginHost::new();
        host.grant_many(
            &plugin_id(),
            [Capability::ReadBuffer, Capability::ShowNotification],
        );
        assert_eq!(
            host.granted_capabilities(&plugin_id()),
            Some(&BTreeSet::from([
                Capability::ReadBuffer,
                Capability::ShowNotification
            ]))
        );
        assert_eq!(
            host.granted_capabilities(&PluginId::new("nobody").expect("id")),
            None
        );
        // Revoking the last grant drops the entry; revoke_all then
        // reports nothing left (old code left an empty entry behind
        // and reported `true`).
        assert!(host.revoke(&plugin_id(), Capability::ReadBuffer));
        assert!(host.revoke(&plugin_id(), Capability::ShowNotification));
        assert_eq!(host.granted_capabilities(&plugin_id()), None);
        assert!(!host.revoke_all(&plugin_id()));
        // grant_many with nothing grants nothing and creates no entry.
        host.grant_many(&plugin_id(), []);
        assert_eq!(host.granted_capabilities(&plugin_id()), None);
    }

    #[test]
    fn authorize_ok_when_all_requested_are_granted() {
        let mut host = PluginHost::new();
        host.grant_many(
            &plugin_id(),
            [Capability::ReadBuffer, Capability::ReadBuffer],
        );
        let manifest = manifest_with(&[Capability::ReadBuffer, Capability::ReadBuffer]);
        assert_eq!(host.authorize(&manifest), Ok(()));
        assert_eq!(host.authorize(&manifest_with(&[])), Ok(()));
    }

    #[test]
    fn authorize_reports_every_missing_capability_sorted_and_deduped() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = manifest_with(&[
            Capability::WriteBuffer,
            Capability::ReadBuffer,
            Capability::RunCommand,
            Capability::WriteBuffer,
        ]);
        assert_eq!(
            host.authorize(&manifest),
            Err(CapabilityError::MissingCapabilities {
                plugin: plugin_id(),
                // Capability Ord order: ReadBuffer < WriteBuffer < ... < RunCommand.
                missing: vec![Capability::WriteBuffer, Capability::RunCommand],
            })
        );
        assert_eq!(
            host.ungranted_requests(&manifest),
            vec![Capability::WriteBuffer, Capability::RunCommand]
        );
    }

    #[test]
    fn invalid_manifest_is_denied_before_any_capability_logic() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = PluginManifest::new(PluginIdentity::new(
            plugin_id(),
            "",
            PluginVersion::new("1").expect("v"),
        ))
        .with_capability(Capability::ReadBuffer);
        assert_eq!(
            host.check_capability(&manifest, Capability::ReadBuffer),
            Err(CapabilityError::InvalidManifest(
                PluginApiError::EmptyPluginName
            ))
        );
        assert!(matches!(
            host.authorize(&manifest),
            Err(CapabilityError::InvalidManifest(_))
        ));
    }

    #[test]
    fn command_without_required_capability_needs_no_grant() {
        let host = PluginHost::new();
        let manifest = manifest_with(&[]);
        let command = CommandContribution::new("wordcount.count", "Count Words");
        assert_eq!(host.check_command(&manifest, &command), Ok(()));
    }

    #[test]
    fn command_capability_is_enforced_like_any_operation() {
        let mut host = PluginHost::new();
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        let mut command = CommandContribution::new("wordcount.count", "Count Words");
        command.required_capability = Some(Capability::ReadBuffer);

        // Requested in manifest, not granted by host -> denied.
        assert_eq!(
            host.check_command(&manifest, &command),
            Err(CapabilityError::CapabilityNotGranted {
                plugin: plugin_id(),
                capability: Capability::ReadBuffer,
            })
        );

        host.grant(&plugin_id(), Capability::ReadBuffer);
        assert_eq!(host.check_command(&manifest, &command), Ok(()));
    }

    #[test]
    fn malformed_command_is_rejected() {
        let host = PluginHost::new();
        let manifest = manifest_with(&[]);
        let command = CommandContribution::new("", "No Id");
        assert_eq!(
            host.check_command(&manifest, &command),
            Err(CapabilityError::InvalidContribution(
                PluginApiError::EmptyCommandId
            ))
        );
    }

    fn contributions() -> PluginContributions {
        PluginContributions {
            commands: vec![
                CommandContribution::new("wordcount.count", "Count Words")
                    .requiring_capability(Capability::ReadBuffer),
                CommandContribution::new("wordcount.ping", "Ping"),
            ],
            keymaps: vec![tide_plugin_api::KeymapContribution::new(
                "ctrl+k",
                "wordcount.count",
            )],
            event_subscriptions: vec![tide_plugin_api::EventSubscription::new(
                tide_plugin_api::EventKind::BufferSaved,
            )],
        }
    }

    #[test]
    fn register_dispatch_and_subscribers() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        host.register(manifest.clone(), contributions())
            .expect("register");

        assert!(host.is_registered(&plugin_id()));
        assert_eq!(host.plugin_ids(), vec![plugin_id()]);
        // Duplicate registration is refused, original kept.
        assert_eq!(
            host.register(manifest.clone(), contributions()),
            Err(CapabilityError::AlreadyRegistered {
                plugin: plugin_id()
            })
        );

        let command = host
            .resolve_command(&plugin_id(), "wordcount.count")
            .expect("dispatch");
        assert_eq!(command.title, "Count Words");
        assert_eq!(
            host.subscribers(tide_plugin_api::EventKind::BufferSaved),
            vec![plugin_id()]
        );
        assert_eq!(
            host.ensure_subscribed(&plugin_id(), tide_plugin_api::EventKind::BufferSaved),
            Ok(())
        );
        assert_eq!(
            host.ensure_subscribed(&plugin_id(), tide_plugin_api::EventKind::BufferOpened),
            Err(CapabilityError::EventNotSubscribed {
                plugin: plugin_id(),
                event: tide_plugin_api::EventKind::BufferOpened,
            })
        );

        // Revocation takes effect at dispatch time, not just registration.
        host.revoke(&plugin_id(), Capability::ReadBuffer);
        assert_eq!(
            host.resolve_command(&plugin_id(), "wordcount.count"),
            Err(CapabilityError::CapabilityNotGranted {
                plugin: plugin_id(),
                capability: Capability::ReadBuffer,
            })
        );
        // Capability-free command still dispatches.
        assert!(host.resolve_command(&plugin_id(), "wordcount.ping").is_ok());
    }

    #[test]
    fn register_rejects_unauthorized_and_dangling_and_unknown_dispatch() {
        let mut host = PluginHost::new();
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        // Requested capability not granted -> authorize fails, nothing stored.
        assert!(host.register(manifest.clone(), contributions()).is_err());
        assert!(!host.is_registered(&plugin_id()));

        host.grant(&plugin_id(), Capability::ReadBuffer);
        let dangling = PluginContributions {
            keymaps: vec![tide_plugin_api::KeymapContribution::new(
                "ctrl+x",
                "ghost.cmd",
            )],
            ..contributions()
        };
        assert!(matches!(
            host.register(manifest.clone(), dangling),
            Err(CapabilityError::InvalidContribution(
                PluginApiError::KeymapForUnknownCommand { .. }
            ))
        ));

        host.register(manifest, contributions())
            .expect("register after fixes");
        assert_eq!(
            host.resolve_command(&plugin_id(), "nope.cmd"),
            Err(CapabilityError::CommandNotFound {
                plugin: plugin_id(),
                command: "nope.cmd".to_owned(),
            })
        );
        let other = PluginId::new("com.example.other").expect("id");
        assert_eq!(
            host.resolve_command(&other, "wordcount.ping"),
            Err(CapabilityError::PluginNotRegistered { plugin: other })
        );
        assert!(host.unregister(&plugin_id()));
        assert!(!host.unregister(&plugin_id()));
        assert!(host.plugin_ids().is_empty());
    }

    #[test]
    fn default_host_allows_nothing() {
        let host = PluginHost::default();
        let manifest = manifest_with(Capability::ALL.as_ref());
        assert_eq!(
            host.ungranted_requests(&manifest).len(),
            Capability::ALL.len()
        );
        assert!(host.authorize(&manifest).is_err());
    }

    #[test]
    fn unregister_then_dispatch_fails_and_reregister_succeeds() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        host.register(manifest.clone(), contributions())
            .expect("register");
        assert!(
            host.resolve_command(&plugin_id(), "wordcount.count")
                .is_ok()
        );

        assert!(host.unregister(&plugin_id()));
        assert!(!host.is_registered(&plugin_id()));
        assert!(host.plugin(&plugin_id()).is_none());
        // Dispatch and event checks both report the plugin as gone,
        // even for a command id that existed before unregistering.
        assert_eq!(
            host.resolve_command(&plugin_id(), "wordcount.count"),
            Err(CapabilityError::PluginNotRegistered {
                plugin: plugin_id()
            })
        );
        assert_eq!(
            host.ensure_subscribed(&plugin_id(), tide_plugin_api::EventKind::BufferSaved),
            Err(CapabilityError::PluginNotRegistered {
                plugin: plugin_id()
            })
        );
        assert!(
            host.subscribers(tide_plugin_api::EventKind::BufferSaved)
                .is_empty()
        );

        // unregister leaves grants untouched, so re-registering the
        // same manifest succeeds without re-granting.
        assert!(host.is_granted(&plugin_id(), Capability::ReadBuffer));
        host.register(manifest, contributions())
            .expect("re-register after unregister");
        assert!(host.is_registered(&plugin_id()));
        let command = host
            .resolve_command(&plugin_id(), "wordcount.count")
            .expect("dispatch after re-register");
        assert_eq!(command.title, "Count Words");
        assert_eq!(
            host.ensure_subscribed(&plugin_id(), tide_plugin_api::EventKind::BufferSaved),
            Ok(())
        );
    }

    #[test]
    fn duplicate_registration_keeps_the_original_contribution() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        host.register(manifest.clone(), contributions())
            .expect("register original");

        // A second registration under the same id, with a retitled
        // command, is refused and must not replace the original.
        let mut replacement = contributions();
        replacement.commands[0].title = "Replaced!".to_owned();
        replacement.commands[1].title = "Replaced Ping".to_owned();
        assert_eq!(
            host.register(manifest, replacement),
            Err(CapabilityError::AlreadyRegistered {
                plugin: plugin_id()
            })
        );
        let command = host
            .resolve_command(&plugin_id(), "wordcount.count")
            .expect("original still dispatchable");
        assert_eq!(command.title, "Count Words");
        let ping = host
            .resolve_command(&plugin_id(), "wordcount.ping")
            .expect("original ping still dispatchable");
        assert_eq!(ping.title, "Ping");
        assert_eq!(
            host.plugin(&plugin_id())
                .expect("registered")
                .manifest()
                .id(),
            &plugin_id()
        );
    }

    #[test]
    fn dispatch_after_revoke_all_denies_capability_commands_only() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        let manifest = manifest_with(&[Capability::ReadBuffer]);
        host.register(manifest, contributions()).expect("register");
        assert!(host.revoke_all(&plugin_id()));
        assert!(!host.revoke_all(&plugin_id()));
        // Capability-requiring command is denied at dispatch time...
        assert_eq!(
            host.resolve_command(&plugin_id(), "wordcount.count"),
            Err(CapabilityError::CapabilityNotGranted {
                plugin: plugin_id(),
                capability: Capability::ReadBuffer,
            })
        );
        // ...while the capability-free command still dispatches, and
        // event subscription checks are unaffected by grants.
        assert!(host.resolve_command(&plugin_id(), "wordcount.ping").is_ok());
        assert_eq!(
            host.ensure_subscribed(&plugin_id(), tide_plugin_api::EventKind::BufferSaved),
            Ok(())
        );
        // Re-granting restores dispatch without re-registration.
        host.grant(&plugin_id(), Capability::ReadBuffer);
        assert!(
            host.resolve_command(&plugin_id(), "wordcount.count")
                .is_ok()
        );
    }
}
