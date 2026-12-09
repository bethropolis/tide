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
//! This crate is pure logic: no runtime, no dispatch, no I/O. When a
//! scripting runtime is eventually chosen, the host wrapper must route
//! every privileged operation through these checks.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use tide_plugin_api::{Capability, CommandContribution, PluginApiError, PluginId, PluginManifest};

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
}

/// Host-side grant table and capability policy.
///
/// Grants are keyed by plugin id and owned by the host. Plugins cannot
/// mutate this table; only host code (driven by user configuration) calls
/// [`PluginHost::grant`] / [`PluginHost::revoke`].
#[derive(Debug, Clone, Default)]
pub struct PluginHost {
    grants: BTreeMap<PluginId, BTreeSet<Capability>>,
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
    pub fn grant_many(
        &mut self,
        plugin_id: &PluginId,
        capabilities: impl IntoIterator<Item = Capability>,
    ) {
        let granted = self.grants.entry(plugin_id.clone()).or_default();
        granted.extend(capabilities);
    }

    /// Revokes one capability. Returns `true` if it had been granted.
    pub fn revoke(&mut self, plugin_id: &PluginId, capability: Capability) -> bool {
        self.grants
            .get_mut(plugin_id)
            .is_some_and(|granted| granted.remove(&capability))
    }

    /// Revokes every grant for `plugin_id`. Returns `true` if the plugin
    /// had any grant entry.
    pub fn revoke_all(&mut self, plugin_id: &PluginId) -> bool {
        self.grants.remove(plugin_id).is_some()
    }

    /// Capabilities currently granted to `plugin_id` (empty if none).
    pub fn granted_capabilities(&self, plugin_id: &PluginId) -> BTreeSet<Capability> {
        self.grants.get(plugin_id).cloned().unwrap_or_default()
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
        assert!(host.revoke_all(&plugin_id()));
        assert!(!host.revoke_all(&plugin_id()));
    }

    #[test]
    fn revoke_all_clears_every_grant() {
        let mut host = PluginHost::new();
        host.grant(&plugin_id(), Capability::ReadBuffer);
        host.grant(&plugin_id(), Capability::WriteBuffer);
        assert!(host.revoke_all(&plugin_id()));
        assert!(host.granted_capabilities(&plugin_id()).is_empty());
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
            BTreeSet::from([Capability::ReadBuffer, Capability::ShowNotification])
        );
        assert!(
            host.granted_capabilities(&PluginId::new("nobody").expect("id"))
                .is_empty()
        );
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
}
