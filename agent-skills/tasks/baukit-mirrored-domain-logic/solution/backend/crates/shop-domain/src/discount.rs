/// Items an order needs for the bulk discount.
pub const BULK_QUANTITY: u32 = 10;

/// The discount of an order in percent.
#[must_use]
pub const fn discount_percent(quantity: u32) -> u32 {
    if quantity >= BULK_QUANTITY { 15 } else { 0 }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    const CASES: &str = include_str!("../../../../fixtures/discount.json");

    #[derive(Deserialize)]
    struct Case {
        name: String,
        quantity: u32,
        percent: u32,
    }

    #[test]
    fn the_discount_matches_the_shared_cases() -> Result<(), serde_json::Error> {
        for case in serde_json::from_str::<Vec<Case>>(CASES)? {
            assert_eq!(discount_percent(case.quantity), case.percent, "{}", case.name);
        }
        Ok(())
    }
}
