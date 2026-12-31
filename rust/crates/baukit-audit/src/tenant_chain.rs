use crate::{DataClass, TenantId};

/// One of the hash chains of a tenant.
///
/// Consent and billing entries stay for years, and a chain only shrinks from its start. So they have chains of
/// their own, and the rows of all other entries go on time.
///
/// A transaction that writes to more than one chain does so in the order billing, consent, main.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AuditChain {
    /// Security, privacy and administration entries, and the consent entries of version 1.
    Main,
    /// Consent entries, and a copy of `subject_erased` for an account that has some.
    Consent,
    Billing,
}

impl AuditChain {
    /// Every chain, in the order retention works on them. A consent entry of version 1 in the main chain can
    /// end with an entry of the consent chain, so the main chain comes first.
    pub const ALL: [Self; 3] = [Self::Main, Self::Consent, Self::Billing];

    /// The chain that takes new entries of `class`.
    #[must_use]
    pub const fn of(class: DataClass) -> Self {
        match class {
            DataClass::Security | DataClass::Privacy | DataClass::Administration => Self::Main,
            DataClass::Consent => Self::Consent,
            DataClass::Billing => Self::Billing,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Consent => "consent",
            Self::Billing => "billing",
        }
    }

    /// What the `tenant_id` column and the entry bytes hold for this chain of `tenant`.
    #[must_use]
    pub fn key(self, tenant: &TenantId) -> String {
        format!("{tenant}{}", self.suffix())
    }

    const fn suffix(self) -> &'static str {
        match self {
            Self::Main => "",
            Self::Consent => "#consent",
            Self::Billing => "#billing",
        }
    }

    /// The tenant in a `key` of this chain, or `None` for the key of another one.
    #[cfg(feature = "archive-job")]
    pub(crate) fn tenant_of(self, key: &str) -> Option<&str> {
        match self {
            Self::Main => (!Self::is_side_key(key)).then_some(key),
            Self::Consent | Self::Billing => key.strip_suffix(self.suffix()),
        }
    }

    /// Whether `key` names a chain other than the main one. No [`TenantId`] does.
    pub(crate) fn is_side_key(key: &str) -> bool {
        [Self::Consent, Self::Billing]
            .iter()
            .any(|chain| key.ends_with(chain.suffix()))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const COLUMN_LENGTH: usize = 128;

    #[test]
    fn no_two_chains_share_a_key_and_every_key_fits_the_column() {
        let longest = "t".repeat(120);
        let tenants = ["a", "a#", "a#consent#", "#consen", longest.as_str()]
            .map(|tenant| TenantId::new(tenant).expect("tenant"));
        let keys: BTreeSet<String> = tenants
            .iter()
            .flat_map(|tenant| AuditChain::ALL.map(|chain| chain.key(tenant)))
            .collect();
        assert_eq!(keys.len(), tenants.len() * AuditChain::ALL.len());
        assert!(keys.iter().all(|key| key.len() <= COLUMN_LENGTH));
        for refused in ["a#consent", "a#billing", "#billing", &"t".repeat(121)] {
            assert!(TenantId::new(refused).is_err(), "{refused}");
        }
    }

    #[cfg(feature = "archive-job")]
    #[test]
    fn only_the_chain_of_a_key_finds_its_tenant() {
        let tenant = TenantId::new("a#").expect("tenant");
        for written in AuditChain::ALL {
            for read in AuditChain::ALL {
                let found = read.tenant_of(&written.key(&tenant)).map(str::to_owned);
                let expected = (read == written).then(|| tenant.as_str().to_owned());
                assert_eq!(found, expected);
            }
        }
    }
}
