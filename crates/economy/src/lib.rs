//! Resource bookkeeping.
//!
//! Resources are small integer ids; the game decides what they mean (stone, wood, …). A
//! [`Stock`] holds amounts, a [`Cost`] is a list of requirements. Trading, upkeep and power
//! networks build on these later.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ResourceId(pub u8);

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cost(pub Vec<(ResourceId, u32)>);

impl Cost {
    pub fn of(items: &[(ResourceId, u32)]) -> Self {
        Self(items.to_vec())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stock {
    amounts: Vec<u32>,
}

impl Stock {
    pub fn get(&self, r: ResourceId) -> u32 {
        self.amounts.get(r.0 as usize).copied().unwrap_or(0)
    }

    pub fn add(&mut self, r: ResourceId, n: u32) {
        let i = r.0 as usize;
        if self.amounts.len() <= i {
            self.amounts.resize(i + 1, 0);
        }
        self.amounts[i] = self.amounts[i].saturating_add(n);
    }

    /// Remove up to `n`; returns how many were actually taken.
    pub fn take(&mut self, r: ResourceId, n: u32) -> u32 {
        let have = self.get(r);
        let t = have.min(n);
        if t > 0 {
            self.amounts[r.0 as usize] -= t;
        }
        t
    }

    pub fn can_afford(&self, cost: &Cost) -> bool {
        cost.0.iter().all(|&(r, n)| self.get(r) >= n)
    }

    /// Give back a whole cost (refunds).
    pub fn add_cost(&mut self, cost: &Cost) {
        for &(r, n) in &cost.0 {
            self.add(r, n);
        }
    }

    /// Nothing at all.
    pub fn is_empty(&self) -> bool {
        self.amounts.iter().all(|&n| n == 0)
    }

    /// Pay `cost` if affordable. All-or-nothing.
    pub fn spend(&mut self, cost: &Cost) -> bool {
        if !self.can_afford(cost) {
            return false;
        }
        for &(r, n) in &cost.0 {
            self.take(r, n);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spend_is_all_or_nothing() {
        let (a, b) = (ResourceId(0), ResourceId(3));
        let mut s = Stock::default();
        s.add(a, 5);
        assert!(!s.spend(&Cost::of(&[(a, 2), (b, 1)])));
        assert_eq!(s.get(a), 5);
        s.add(b, 1);
        assert!(s.spend(&Cost::of(&[(a, 2), (b, 1)])));
        assert_eq!((s.get(a), s.get(b)), (3, 0));
    }
}
