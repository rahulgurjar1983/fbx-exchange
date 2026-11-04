macro_rules! newtype {
    ($(#[$doc:meta])* $name:ident, $inner:ty, $get:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
        #[serde(transparent)]
        pub struct $name($inner);

        impl $name {
            /// Wraps a raw value.
            #[must_use]
            pub const fn new(value: $inner) -> Self {
                Self(value)
            }

            /// Returns the raw value.
            #[must_use]
            pub const fn $get(self) -> $inner {
                self.0
            }
        }
    };
}

newtype!(
    /// A price in ticks of 0.01 USDT per BTC.
    Price,
    u64,
    ticks
);
newtype!(
    /// A size in lots of 0.0001 BTC.
    Lots,
    u64,
    get
);
newtype!(
    /// The id of a trading account.
    AccountId,
    u128,
    get
);
newtype!(
    /// The id of an order, unique across the exchange.
    OrderId,
    u128,
    get
);
newtype!(
    /// The batch an order belongs to, by its seal's sequence number.
    ///
    /// On the active chain (spec 1 Records 2 and 3), a later batch has a higher number. The
    /// caller passes numbers from that chain only.
    BatchId,
    u64,
    get
);
newtype!(
    /// A journal sequence number that ranks one account's orders (rule 10).
    ///
    /// Inside a priority group, an account's lots fill its orders lowest `Seq` first, then
    /// lowest [`OrderId`] if two share a `Seq`.
    Seq,
    u64,
    get
);

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
/// The side of an order.
pub enum Side {
    /// Buys BTC with USDT.
    Buy,
    /// Sells BTC for USDT.
    Sell,
}

/// An open limit order as the core sees it at the seal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Order {
    /// The order's id.
    pub id: OrderId,
    /// The account that placed it.
    pub account: AccountId,
    /// Buy or sell.
    pub side: Side,
    /// The limit: the highest price a buy pays or the lowest a sell takes.
    pub price: Price,
    /// The size still open.
    pub lots: Lots,
    /// The batch the order was accepted in, or last lost priority in (rule 8).
    pub batch: BatchId,
    /// Ranks this order among its account's orders in one priority group (rule 10).
    pub seq: Seq,
}

impl Order {
    /// The largest order the exchange accepts: 1,000 BTC.
    pub const MAX_LOTS: Lots = Lots::new(10_000_000);

    pub(crate) fn eligible(&self, price: Price) -> bool {
        match self.side {
            Side::Buy => self.price >= price,
            Side::Sell => self.price <= price,
        }
    }
}
