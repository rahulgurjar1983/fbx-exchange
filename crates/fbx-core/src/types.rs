macro_rules! newtype {
    ($name:ident, $inner:ty, $get:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name($inner);

        impl $name {
            #[must_use]
            pub const fn new(value: $inner) -> Self {
                Self(value)
            }

            #[must_use]
            pub const fn $get(self) -> $inner {
                self.0
            }
        }
    };
}

newtype!(Price, u64, ticks);
newtype!(Lots, u64, get);
newtype!(AccountId, u128, get);
newtype!(OrderId, u128, get);
newtype!(BatchId, u64, get);
newtype!(Seq, u64, get);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub id: OrderId,
    pub account: AccountId,
    pub side: Side,
    pub price: Price,
    pub lots: Lots,
    pub batch: BatchId,
    pub seq: Seq,
}

impl Order {
    pub const MAX_LOTS: Lots = Lots::new(10_000_000);

    pub(crate) fn eligible(&self, price: Price) -> bool {
        match self.side {
            Side::Buy => self.price >= price,
            Side::Sell => self.price <= price,
        }
    }
}
