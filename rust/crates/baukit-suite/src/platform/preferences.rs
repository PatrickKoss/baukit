use super::{HubClient, HubError, PlatformError};
use baukit_resilience::{Clock, SystemClock};
use jiff::{civil::Time, tz::TimeZone};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Arc};

const NOT_FOUND: u16 = 404;
const SUBJECT_NOT_FOUND: &str = "platform_subject_not_found";
const TIME_FORMAT: &str = "%H:%M";

/// Hours without notifications, in the time zone of the account. `start` lies after `end` when the
/// hours span midnight.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountQuietHours {
    pub start: Time,
    pub end: Time,
    pub time_zone: TimeZone,
}

/// The notification settings of an account, as the calling product sees them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountPreferences {
    pub quiet_hours: Option<AccountQuietHours>,
    /// The push switch of the calling product. `None` when the account never set it, so the
    /// product's own setting counts.
    pub push: Option<bool>,
    /// 0 before the account changed a setting. Store an answer only over a lower revision.
    pub revision: u64,
}

/// Reads `GET /platform/v1/preferences/{suiteSubject}`. Requires `preferences:read`.
pub struct HubPreferences<K = SystemClock> {
    hub: Arc<HubClient<K>>,
}
impl<K> Clone for HubPreferences<K> {
    fn clone(&self) -> Self {
        Self {
            hub: Arc::clone(&self.hub),
        }
    }
}
impl<K: Clock + 'static> HubPreferences<K> {
    pub fn new(hub: Arc<HubClient<K>>) -> Self {
        Self { hub }
    }
    /// The settings of `suite_subject` at `min_revision` or later. Pass the revision of the
    /// `preferences.changed` event, or 0 for a read without an event. `None` when the hub has no
    /// settings for this product to read, because the person is unknown, erased or never used the
    /// product.
    ///
    /// # Errors
    ///
    /// `PlatformError::Unavailable` when the answer is older than `min_revision`, breaks the
    /// contract, or the hub refused or did not answer. The hub then sends the event again.
    pub async fn read(
        &self,
        suite_subject: &str,
        min_revision: u64,
    ) -> Result<Option<AccountPreferences>, PlatformError> {
        let answer: PreferencesAnswer =
            match self.hub.get_json(&["preferences", suite_subject]).await {
                Ok(answer) => answer,
                Err(HubError::Rejected {
                    status: NOT_FOUND,
                    code: Some(code),
                }) if code == SUBJECT_NOT_FOUND => return Ok(None),
                Err(error) => {
                    tracing::warn!(?error, "the account preferences were not read");
                    return Err(PlatformError::Unavailable);
                }
            };
        if answer.revision < min_revision {
            tracing::warn!(
                revision = answer.revision,
                min_revision,
                "the hub answered account preferences older than their event"
            );
            return Err(PlatformError::Unavailable);
        }
        let Some(preferences) = answer.into_preferences(self.hub.product_id()) else {
            tracing::warn!("the hub answered quiet hours that are no time or time zone");
            return Err(PlatformError::Unavailable);
        };
        Ok(Some(preferences))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreferencesAnswer {
    quiet_hours: Option<QuietHoursAnswer>,
    #[serde(default)]
    per_product: BTreeMap<String, ProductSwitch>,
    revision: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuietHoursAnswer {
    start: String,
    end: String,
    time_zone: String,
}
#[derive(Deserialize)]
struct ProductSwitch {
    push: bool,
}
impl PreferencesAnswer {
    fn into_preferences(self, product_id: &str) -> Option<AccountPreferences> {
        let quiet_hours = match self.quiet_hours {
            None => None,
            Some(quiet) => Some(AccountQuietHours {
                start: Time::strptime(TIME_FORMAT, &quiet.start).ok()?,
                end: Time::strptime(TIME_FORMAT, &quiet.end).ok()?,
                time_zone: TimeZone::get(&quiet.time_zone).ok()?,
            }),
        };
        Some(AccountPreferences {
            quiet_hours,
            push: self.per_product.get(product_id).map(|switch| switch.push),
            revision: self.revision,
        })
    }
}
