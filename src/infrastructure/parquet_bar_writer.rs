use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;

use arrow_array::{Array, Float64Array, Int64Array, RecordBatch, TimestampMicrosecondArray};
use arrow_schema::{DataType, Field, Schema, TimeUnit};
use parquet::arrow::ArrowWriter;

use crate::domain::market_bar::{MarketBar, MinuteBar};

fn trade_date_to_timestamp_us(date: i32) -> i64 {
    let year = (date / 10000) as i32;
    let month = ((date % 10000) / 100) as u32;
    let day = (date % 100) as u32;

    chrono::NaiveDate::from_ymd_opt(year, month, day)
        .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_micros())
        .unwrap_or(0)
}

enum AdjustMode {
    Raw,
    Forward,
    Backward,
}

fn build_pandas_metadata(mode: &AdjustMode) -> String {
    let mut columns = vec![
        r#"{"name":"Open","field_name":"Open","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"High","field_name":"High","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"Low","field_name":"Low","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"Close","field_name":"Close","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"Volume","field_name":"Volume","pandas_type":"int64","numpy_type":"int64","metadata":null}"#,
        r#"{"name":"Amount","field_name":"Amount","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
    ];
    if matches!(mode, AdjustMode::Raw) {
        columns.push(r#"{"name":"adj_factor","field_name":"adj_factor","pandas_type":"float64","numpy_type":"float64","metadata":null}"#);
    }
    columns.push(r#"{"name":"trade_date","field_name":"trade_date","pandas_type":"datetime","numpy_type":"datetime64[us]","metadata":null}"#);

    let columns_json = columns.join(",");

    format!(
        r#"{{"index_columns":["trade_date"],"column_indexes":[{{"name":null,"field_name":null,"pandas_type":"unicode","numpy_type":"str","metadata":{{"encoding":"UTF-8"}}}}],"columns":[{columns_json}],"attributes":{{}},"creator":{{"library":"pyarrow","version":"24.0.0"}},"pandas_version":"3.0.2"}}"#
    )
}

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

    let trade_dates: Vec<i64> = bars.iter().map(|bar| trade_date_to_timestamp_us(bar.trade_date)).collect();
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
    fields.push(Field::new("trade_date", DataType::Timestamp(TimeUnit::Microsecond, None), false));

    let pandas_meta = build_pandas_metadata(&mode);
    let schema = Arc::new(Schema::new_with_metadata(
        fields,
        [("pandas".to_string(), pandas_meta)].into(),
    ));

    let mut columns: Vec<Arc<dyn Array>> = vec![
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
    columns.push(Arc::new(TimestampMicrosecondArray::from(trade_dates)));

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

pub fn write_market_bars_with_adj_factors_to_parquet(
    path: &Path,
    bars: &[MarketBar],
    adj_factors: &[f64],
) -> Result<(), String> {
    write_market_bars_to_parquet_impl(path, bars, adj_factors, AdjustMode::Raw)
}

pub fn write_forward_adjusted_market_bars_to_parquet(
    path: &Path,
    bars: &[MarketBar],
    adj_factors: &[f64],
) -> Result<(), String> {
    write_market_bars_to_parquet_impl(path, bars, adj_factors, AdjustMode::Forward)
}

pub fn write_backward_adjusted_market_bars_to_parquet(
    path: &Path,
    bars: &[MarketBar],
    adj_factors: &[f64],
) -> Result<(), String> {
    write_market_bars_to_parquet_impl(path, bars, adj_factors, AdjustMode::Backward)
}

fn minute_trade_date_to_timestamp_us(trade_date: i32, trade_time: i32) -> i64 {
    let year = (trade_date / 10000) as i32;
    let month = ((trade_date % 10000) / 100) as u32;
    let day = (trade_date % 100) as u32;
    let hour = (trade_time / 60) as u32;
    let min = (trade_time % 60) as u32;

    chrono::NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|d| d.and_hms_opt(hour, min, 0))
        .map(|dt| dt.and_utc().timestamp_micros())
        .unwrap_or(0)
}

fn build_minute_pandas_metadata() -> String {
    let columns = [
        r#"{"name":"Open","field_name":"Open","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"High","field_name":"High","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"Low","field_name":"Low","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"Close","field_name":"Close","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"Volume","field_name":"Volume","pandas_type":"int64","numpy_type":"int64","metadata":null}"#,
        r#"{"name":"Amount","field_name":"Amount","pandas_type":"float64","numpy_type":"float64","metadata":null}"#,
        r#"{"name":"trade_date","field_name":"trade_date","pandas_type":"datetime","numpy_type":"datetime64[us]","metadata":null}"#,
    ];
    let columns_json = columns.join(",");

    format!(
        r#"{{"index_columns":["trade_date"],"column_indexes":[{{"name":null,"field_name":null,"pandas_type":"unicode","numpy_type":"str","metadata":{{"encoding":"UTF-8"}}}}],"columns":[{columns_json}],"attributes":{{}},"creator":{{"library":"pyarrow","version":"24.0.0"}},"pandas_version":"3.0.2"}}"#
    )
}

/// 将分钟线数据写入 Parquet 文件。
///
/// `trade_date` 和 `trade_time` 合并为带时分信息的 Timestamp 列，作为 Pandas Datetime 索引。
pub fn write_minute_bars_to_parquet(path: &Path, bars: &[MinuteBar]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create_dir_all {}: {err}", parent.display()))?;
    }

    let opens: Vec<f64> = bars.iter().map(|b| b.open).collect();
    let highs: Vec<f64> = bars.iter().map(|b| b.high).collect();
    let lows: Vec<f64> = bars.iter().map(|b| b.low).collect();
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let volumes: Vec<i64> = bars.iter().map(|b| b.volume).collect();
    let amounts: Vec<f64> = bars.iter().map(|b| b.amount).collect();
    let trade_dates: Vec<i64> = bars
        .iter()
        .map(|b| minute_trade_date_to_timestamp_us(b.trade_date, b.trade_time))
        .collect();

    let fields = vec![
        Field::new("Open", DataType::Float64, false),
        Field::new("High", DataType::Float64, false),
        Field::new("Low", DataType::Float64, false),
        Field::new("Close", DataType::Float64, false),
        Field::new("Volume", DataType::Int64, false),
        Field::new("Amount", DataType::Float64, false),
        Field::new(
            "trade_date",
            DataType::Timestamp(TimeUnit::Microsecond, None),
            false,
        ),
    ];

    let pandas_meta = build_minute_pandas_metadata();
    let schema = Arc::new(Schema::new_with_metadata(
        fields,
        [("pandas".to_string(), pandas_meta)].into(),
    ));

    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Float64Array::from(opens)),
        Arc::new(Float64Array::from(highs)),
        Arc::new(Float64Array::from(lows)),
        Arc::new(Float64Array::from(closes)),
        Arc::new(Int64Array::from(volumes)),
        Arc::new(Float64Array::from(amounts)),
        Arc::new(TimestampMicrosecondArray::from(trade_dates)),
    ];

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
        assert!(batch.column_by_name("trade_date").is_some());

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
