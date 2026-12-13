const BULK_QUANTITY = 10;

/** The discount of an order in percent, shown before the server confirms it. */
export function discountPercent(quantity: number): number {
  return quantity >= BULK_QUANTITY ? 15 : 0;
}
