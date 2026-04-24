use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;

use arrow_array::{Array, Date64Array, Float64Array, Int64Array, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;

use crate::domain::market_bar::MarketBar;

/// 将 `YYYYMMDD` 格式的日期转换为 UTC 午夜时间戳（毫秒）。
fn trade_date_to_timestamp(date: i32) -> i64 {
    let year = (date / 10000) as i32;
    let month = ((date % 10000) / 100) as u32;
    let day = (date % 100) as u32;

    chrono::NaiveDate::from_ymd_opt(year, month, day)
        .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis())
        .unwrap_or(0)
}

/// 复权模式。
enum AdjustMode {
    /// 不复权，输出原始价格及复权因子
    Raw,
    /// 前复权，最新价格不变，历史价格向下调整
    Forward,
    /// 后复权，最早价格不变，后续价格向上调整
    Backward,
}

/// 将日线 K 线数据写入 Parquet 文件。
///
/// 根据 `mode` 决定输出格式和价格调整方式：
/// - Raw: 输出原始 OHLCV + adj_factor
/// - Forward: OHLC 乘以复权因子（前复权）
/// - Backward: OHLC 乘以复权因子再除以首个因子（后复权）
fn write_market_bars_to_parquet_impl(
    path: &Path,
    bars: &[MarketBar],
    adj_factors: &[f64],
    mode: AdjustMode,
) -> Result<(), String> {
    if bars.len() != adj_factors.len() {
        return Err(format!(
            "adj factor length mismatch: bars={}, factors={}",
            bars.len(),
            adj_factors.len()
        ));
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create_dir_all {}: {err}", parent.display()))?;
    }

    let first_factor = adj_factors.first().copied().unwrap_or(1.0);
    if matches!(mode, AdjustMode::Backward) && first_factor <= 0.0 {
        return Err("first adj_factor must be positive for backward adjustment".to_string());
    }

    let trade_dates: Vec<i64> = bars.iter().map(|bar| trade_date_to_timestamp(bar.trade_date)).collect();
    let volumes: Vec<i64> = bars.iter().map(|bar| bar.volume).collect();
    let amounts: Vec<f64> = bars.iter().map(|bar| bar.amount).collect();

    let (opens, highs, lows, closes) = match mode {
        AdjustMode::Raw => (
            bars.iter().map(|bar| bar.open).collect::<Vec<_>>(),
            bars.iter().map(|bar| bar.high).collect::<Vec<_>>(),
            bars.iter().map(|bar| bar.low).collect::<Vec<_>>(),
            bars.iter().map(|bar| bar.close).collect::<Vec<_>>(),
        ),
        AdjustMode::Forward => (
            bars.iter().zip(adj_factors).map(|(b, f)| b.open * f).collect(),
            bars.iter().zip(adj_factors).map(|(b, f)| b.high * f).collect(),
            bars.iter().zip(adj_factors).map(|(b, f)| b.low * f).collect(),
            bars.iter().zip(adj_factors).map(|(b, f)| b.close * f).collect(),
        ),
        AdjustMode::Backward => (
            bars.iter().zip(adj_factors).map(|(b, f)| b.open * f / first_factor).collect(),
            bars.iter().zip(adj_factors).map(|(b, f)| b.high * f / first_factor).collect(),
            bars.iter().zip(adj_factors).map(|(b, f)| b.low * f / first_factor).collect(),
            bars.iter().zip(adj_factors).map(|(b, f)| b.close * f / first_factor).collect(),
        ),
    };

    let mut fields = vec![
        Field::new("trade_date", DataType::Date64, false),
        Field::new("Open", DataType::Float64, false),
        Field::new("High", DataType::Float64, false),
        Field::new("Low", DataType::Float64, false),
        Field::new("Close", DataType::Float64, false),
        Field::new("Volume", DataType::Int64, false),
        Field::new("Amount", DataType::Float64, false),
    ];
    if matches!(mode, AdjustMode::Raw) {
        fields.push(Field::new("adj_factor", DataType::Float64, false));
    }
    let schema = Arc::new(Schema::new(fields));

    let mut columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Date64Array::from(trade_dates)),
        Arc::new(Float64Array::from(opens)),
        Arc::new(Float64Array::from(highs)),
        Arc::new(Float64Array::from(lows)),
        Arc::new(Float64Array::from(closes)),
        Arc::new(Int64Array::from(volumes)),
        Arc::new(Float64Array::from(amounts)),
    ];
    if matches!(mode, AdjustMode::Raw) {
        columns.push(Arc::new(Float64Array::from(adj_factors.to_vec())));
    }

    let batch = RecordBatch::try_new(schema.clone(), columns)
        .map_err(|err| format!("record batch build failed: {err}"))?;

    let file = File::create(path).map_err(|err| format!("create {}: {err}", path.display()))?;
    let mut writer = ArrowWriter::try_new(file, schema, None)
        .map_err(|err| format!("create parquet writer {}: {err}", path.display()))?;

    writer
        .write(&batch)
        .map_err(|err| format!("write parquet batch {}: {err}", path.display()))?;

    writer
        .close()
        .map_err(|err| format!("close parquet writer {}: {err}", path.display()))?;

    Ok(())
}

/// 将日线 K 线数据及复权因子写入 Parquet 文件（不复权）。
///
/// 输出列：trade_date, Open, High, Low, Close, Volume, Amount, adj_factor
pub fn write_market_bars_with_adj_factors_to_parquet(
    path: &Path,
    bars: &[MarketBar],
    adj_factors: &[f64],
) -> Result<(), String> {
    write_market_bars_to_parquet_impl(path, bars, adj_factors, AdjustMode::Raw)
}

/// 将前复权日线 K 线数据写入 Parquet 文件。
///
/// 前复权：最新价格不变，历史价格乘以复权因子向下调整。
/// 输出列：trade_date, Open, High, Low, Close, Volume, Amount
pub fn write_forward_adjusted_market_bars_to_parquet(
    path: &Path,
    bars: &[MarketBar],
    adj_factors: &[f64],
) -> Result<(), String> {
    write_market_bars_to_parquet_impl(path, bars, adj_factors, AdjustMode::Forward)
}

/// 将后复权日线 K 线数据写入 Parquet 文件。
///
/// 后复权：最早价格不变，后续价格根据复权因子向上调整。
/// 输出列：trade_date, Open, High, Low, Close, Volume, Amount
pub fn write_backward_adjusted_market_bars_to_parquet(
    path: &Path,
    bars: &[MarketBar],
    adj_factors: &[f64],
) -> Result<(), String> {
    write_market_bars_to_parquet_impl(path, bars, adj_factors, AdjustMode::Backward)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::{SystemTime, UNIX_EPOCH};

    use arrow_array::Float64Array;
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

    use super::{
        write_backward_adjusted_market_bars_to_parquet,
        write_forward_adjusted_market_bars_to_parquet,
        write_market_bars_with_adj_factors_to_parquet,
    };
    use crate::domain::market_bar::MarketBar;

    fn temp_parquet_path(name: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir();
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after epoch")
            .as_millis();
        base.join(format!("tdx_converter_{name}_{millis}.parquet"))
    }

    fn sample_bars() -> Vec<MarketBar> {
        vec![
            MarketBar {
                symbol: "512890.SH".to_string(),
                trade_date: 20240101,
                open: 1.0,
                high: 1.1,
                low: 0.9,
                close: 1.05,
                amount: 1000.0,
                volume: 1000,
            },
            MarketBar {
                symbol: "512890.SH".to_string(),
                trade_date: 20240102,
                open: 2.0,
                high: 2.2,
                low: 1.8,
                close: 2.1,
                amount: 2000.0,
                volume: 2000,
            },
        ]
    }

    #[test]
    fn writes_raw_parquet_with_adj_factor() {
        let path = temp_parquet_path("raw");
        let bars = sample_bars();
        let factors = vec![0.5, 1.0];

        write_market_bars_with_adj_factors_to_parquet(&path, &bars, &factors)
            .expect("write should succeed");

        let file = File::open(&path).expect("parquet file should open");
        let builder =
            ParquetRecordBatchReaderBuilder::try_new(file).expect("parquet builder should open");
        let mut reader = builder.build().expect("parquet reader should build");
        let batch = reader
            .next()
            .expect("batch should exist")
            .expect("batch should parse");

        assert!(batch.column_by_name("Open").is_some());
        assert!(batch.column_by_name("adj_factor").is_some());

        let adj = batch
            .column_by_name("adj_factor")
            .unwrap()
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        assert_eq!(adj.value(0), 0.5);
        assert_eq!(adj.value(1), 1.0);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn writes_forward_adjusted_parquet() {
        let path = temp_parquet_path("fwd");
        let bars = sample_bars();
        let factors = vec![0.5, 1.0];

        write_forward_adjusted_market_bars_to_parquet(&path, &bars, &factors)
            .expect("write should succeed");

        let file = File::open(&path).expect("parquet file should open");
        let builder =
            ParquetRecordBatchReaderBuilder::try_new(file).expect("parquet builder should open");
        let mut reader = builder.build().expect("parquet reader should build");
        let batch = reader
            .next()
            .expect("batch should exist")
            .expect("batch should parse");

        assert!(batch.column_by_name("Open").is_some());
        assert!(batch.column_by_name("adj_factor").is_none());

        let close = batch
            .column_by_name("Close")
            .unwrap()
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        assert!((close.value(0) - 1.05 * 0.5).abs() < 1e-9);
        assert!((close.value(1) - 2.1 * 1.0).abs() < 1e-9);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn writes_backward_adjusted_parquet() {
        let path = temp_parquet_path("bwd");
        let bars = sample_bars();
        let factors = vec![0.5, 1.0];

        write_backward_adjusted_market_bars_to_parquet(&path, &bars, &factors)
            .expect("write should succeed");

        let file = File::open(&path).expect("parquet file should open");
        let builder =
            ParquetRecordBatchReaderBuilder::try_new(file).expect("parquet builder should open");
        let mut reader = builder.build().expect("parquet reader should build");
        let batch = reader
            .next()
            .expect("batch should exist")
            .expect("batch should parse");

        let close = batch
            .column_by_name("Close")
            .unwrap()
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        assert!((close.value(0) - 1.05 * 0.5 / 0.5).abs() < 1e-9);
        assert!((close.value(1) - 2.1 * 1.0 / 0.5).abs() < 1e-9);

        let _ = std::fs::remove_file(&path);
    }
}
