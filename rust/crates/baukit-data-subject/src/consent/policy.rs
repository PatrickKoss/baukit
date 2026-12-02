use std::collections::BTreeSet;

use super::{
    ConsentChange, ConsentDecision, ConsentError, ConsentRecord, ConsentSource, PolicyVersion,
    Purpose,
};

/// The purposes a product asks consent for, read from configuration.
///
/// `exempt` lists the purposes that need no consent, such as strictly necessary storage. It is
/// configuration rather than code because the rule may move from TDDDG section 25 into
/// GDPR Art. 88a. `global_privacy_control` lists the purposes a `Sec-GPC: 1` request opts out
/// of, usually the CCPA `sale` and `share` purposes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentPolicy {
    version: PolicyVersion,
    purposes: BTreeSet<Purpose>,
    exempt: BTreeSet<Purpose>,
    global_privacy_control: BTreeSet<Purpose>,
}

impl ConsentPolicy {
    /// # Errors
    ///
    /// [`ConsentError::InvalidPolicy`] when an exempt or GPC purpose is not in `purposes`, or a
    /// purpose is both exempt and covered by GPC.
    pub fn new(
        version: PolicyVersion,
        purposes: BTreeSet<Purpose>,
        exempt: BTreeSet<Purpose>,
        global_privacy_control: BTreeSet<Purpose>,
    ) -> Result<Self, ConsentError> {
        if !exempt.is_subset(&purposes) {
            return Err(ConsentError::InvalidPolicy(
                "an exempt purpose is not a listed purpose",
            ));
        }
        if !global_privacy_control.is_subset(&purposes) {
            return Err(ConsentError::InvalidPolicy(
                "a Global Privacy Control purpose is not a listed purpose",
            ));
        }
        if !exempt.is_disjoint(&global_privacy_control) {
            return Err(ConsentError::InvalidPolicy(
                "a purpose cannot be both exempt and covered by Global Privacy Control",
            ));
        }
        Ok(Self {
            version,
            purposes,
            exempt,
            global_privacy_control,
        })
    }

    /// The current policy version.
    #[must_use]
    pub const fn version(&self) -> &PolicyVersion {
        &self.version
    }

    /// The purposes that need no consent.
    #[must_use]
    pub const fn exempt(&self) -> &BTreeSet<Purpose> {
        &self.exempt
    }

    /// The purposes that ask for consent.
    pub fn consentable(&self) -> impl Iterator<Item = &Purpose> {
        self.purposes.difference(&self.exempt)
    }

    /// Checks that an account may decide about `purpose` under `version`.
    ///
    /// # Errors
    ///
    /// [`ConsentError::UnknownPurpose`], [`ConsentError::ExemptPurpose`] or
    /// [`ConsentError::StalePolicyVersion`].
    pub fn check(&self, purpose: &Purpose, version: &PolicyVersion) -> Result<(), ConsentError> {
        if !self.purposes.contains(purpose) {
            return Err(ConsentError::UnknownPurpose);
        }
        if self.exempt.contains(purpose) {
            return Err(ConsentError::ExemptPurpose);
        }
        if version != &self.version {
            return Err(ConsentError::StalePolicyVersion);
        }
        Ok(())
    }

    /// Whether a Global Privacy Control signal opts out of `purpose`.
    #[must_use]
    pub fn covered_by_global_privacy_control(&self, purpose: &Purpose) -> bool {
        self.global_privacy_control.contains(purpose)
    }

    /// Whether processing for `purpose` may run, given the account's current decisions. An
    /// exempt purpose always may; any other needs a grant under the current policy version.
    #[must_use]
    pub fn permits(&self, current: &[ConsentRecord], purpose: &Purpose) -> bool {
        if self.exempt.contains(purpose) {
            return true;
        }
        current.iter().any(|record| {
            &record.purpose == purpose
                && record.decision == ConsentDecision::Granted
                && record.policy_version == self.version
        })
    }

    /// The withdrawals a `Sec-GPC: 1` request adds: one per covered purpose that is not already
    /// withdrawn, so repeated signals do not grow the history.
    #[must_use]
    pub fn global_privacy_control_withdrawals(
        &self,
        current: &[ConsentRecord],
    ) -> Vec<ConsentChange> {
        self.global_privacy_control
            .iter()
            .filter(|purpose| {
                !current.iter().any(|record| {
                    &&record.purpose == purpose && record.decision == ConsentDecision::Withdrawn
                })
            })
            .map(|purpose| ConsentChange {
                purpose: purpose.clone(),
                decision: ConsentDecision::Withdrawn,
                policy_version: self.version.clone(),
                source: ConsentSource::GlobalPrivacyControl,
            })
            .collect()
    }
}

/// Whether a `Sec-GPC` header value is the opt-out signal. The specification defines only `1`;
/// any other value, or no header, means no signal.
#[must_use]
pub fn global_privacy_control(value: Option<&[u8]>) -> bool {
    value.is_some_and(|value| value.trim_ascii() == b"1")
}
