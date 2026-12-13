/// Units of one item. `reserved` units are still on hand and belong to an order.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Stock {
    on_hand: u32,
    reserved: u32,
}

impl Stock {
    /// Adds delivered units. Returns whether they fit.
    pub fn receive(&mut self, units: u32) -> bool {
        let Some(total) = self.on_hand.checked_add(units) else {
            return false;
        };
        self.on_hand = total;
        true
    }

    /// Reserves units for an order. Returns whether enough were free.
    pub fn reserve(&mut self, units: u32) -> bool {
        if units > self.available() {
            return false;
        }
        self.reserved += units;
        true
    }

    /// Frees reserved units. Returns whether that many were reserved.
    pub fn release(&mut self, units: u32) -> bool {
        if units > self.reserved {
            return false;
        }
        self.reserved -= units;
        true
    }

    /// Sends reserved units to the customer. Returns whether that many were reserved.
    pub fn ship(&mut self, units: u32) -> bool {
        if !self.release(units) {
            return false;
        }
        self.on_hand -= units;
        true
    }

    /// Units an order can still reserve.
    #[must_use]
    pub const fn available(&self) -> u32 {
        self.on_hand - self.reserved
    }
}
