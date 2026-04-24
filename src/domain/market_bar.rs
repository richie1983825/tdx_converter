#[derive(Clone, Debug, PartialEq)]
pub struct MarketBar {
    pub symbol: String,
    pub trade_date: i32,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub amount: f64,
    pub volume: i64,
}
