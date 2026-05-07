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

/// 分钟级别的行情数据。
///
/// `trade_time` 为分钟数（从午夜 00:00 起算），如 571 表示 09:31。
#[derive(Clone, Debug, PartialEq)]
pub struct MinuteBar {
    pub symbol: String,
    pub trade_date: i32,
    pub trade_time: i32,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub amount: f64,
    pub volume: i64,
}
