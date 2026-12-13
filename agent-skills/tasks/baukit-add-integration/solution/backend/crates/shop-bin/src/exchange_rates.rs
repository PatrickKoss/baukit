use baukit_egress::{EgressError, EgressOptions, EgressRequest, GuardedClient};
use url::Url;

const RATES_URL: &str = "https://rates.example.com/v1/latest";

/// Reads the daily exchange rates of the rates provider.
pub struct ExchangeRates {
    client: GuardedClient,
    url: Url,
}

impl ExchangeRates {
    /// # Errors
    ///
    /// Returns an error when the egress client cannot be built.
    pub fn new(options: EgressOptions) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            client: GuardedClient::new("exchange-rates", options)?,
            url: Url::parse(RATES_URL)?,
        })
    }

    /// # Errors
    ///
    /// Returns an error when the provider does not answer with a success status in time.
    pub async fn latest(&self) -> Result<Vec<u8>, EgressError> {
        let response = self
            .client
            .execute(EgressRequest::get(self.url.clone()))
            .await?;
        Ok(response.body().to_vec())
    }
}
