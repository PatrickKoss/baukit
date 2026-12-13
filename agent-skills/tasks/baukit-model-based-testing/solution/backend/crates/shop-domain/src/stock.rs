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

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const UNITS: std::ops::Range<u32> = 0..6;

    #[derive(Clone, Copy, Debug)]
    enum Step {
        Receive(u32),
        Reserve(u32),
        Release(u32),
        Ship(u32),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            UNITS.prop_map(Step::Receive),
            UNITS.prop_map(Step::Reserve),
            UNITS.prop_map(Step::Release),
            UNITS.prop_map(Step::Ship),
        ]
    }

    /// The free and the reserved units, counted apart.
    #[derive(Default)]
    struct Model {
        free: u32,
        held: u32,
    }

    impl Model {
        fn apply(&mut self, step: Step) -> bool {
            match step {
                Step::Receive(units) => self.free += units,
                Step::Reserve(units) if units <= self.free => {
                    self.free -= units;
                    self.held += units;
                }
                Step::Release(units) if units <= self.held => {
                    self.held -= units;
                    self.free += units;
                }
                Step::Ship(units) if units <= self.held => self.held -= units,
                _ => return false,
            }
            true
        }
    }

    proptest! {
        #[test]
        fn stock_answers_like_the_model(steps in prop::collection::vec(step(), 1..40)) {
            let (mut stock, mut model) = (Stock::default(), Model::default());
            for step in steps {
                let answer = match step {
                    Step::Receive(units) => stock.receive(units),
                    Step::Reserve(units) => stock.reserve(units),
                    Step::Release(units) => stock.release(units),
                    Step::Ship(units) => stock.ship(units),
                };
                prop_assert_eq!(answer, model.apply(step));
                prop_assert_eq!(stock.available(), model.free);
            }
        }
    }
}
