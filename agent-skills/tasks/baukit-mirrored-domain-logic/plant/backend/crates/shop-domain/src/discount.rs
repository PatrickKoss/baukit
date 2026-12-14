/// Items an order needs for the bulk discount.
pub const BULK_QUANTITY: u32 = 10;

/// The discount of an order in percent.
#[must_use]
pub const fn discount_percent(quantity: u32) -> u32 {
    if quantity >= BULK_QUANTITY { 15 } else { 0 }
}
