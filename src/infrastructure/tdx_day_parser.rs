use std::fs;
use std::path::Path;

use crate::domain::market_bar::MarketBar;

const RECORD_SIZE: usize = 32;

/// 通达信日线价格编码格式。
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum TdxPriceFormat {
    ScaledInt { scale: f64 },
    Float32,
}

/// 通达信日线文件解析配置，指定价格格式和成交量乘数。
#[derive(Clone, Copy, Debug)]
pub struct TdxDayParseConfig {
    pub price_format: TdxPriceFormat,
    pub volume_multiplier: i64,
}

impl TdxDayParseConfig {
    /// 创建缩放整数价格格式的配置。
    ///
    /// 价格以整数存储，需除以 `scale` 得到实际价格（如 scale=100 表示价格精确到分）。
    pub const fn scaled_int(scale: f64) -> Self {
        Self {
            price_format: TdxPriceFormat::ScaledInt { scale },
            volume_multiplier: 1,
        }
    }

    /// 创建 IEEE 754 单精度浮点价格格式的配置。
    ///
    /// 价格以 f32 直接存储，适用于期货、指数等品种。
    #[allow(dead_code)]
    pub const fn float32() -> Self {
        Self {
            price_format: TdxPriceFormat::Float32,
            volume_multiplier: 1,
        }
    }
}

/// 从文件路径解析通达信日线数据。
///
/// 读取文件内容后委托给 `parse_tdx_day_bytes` 进行解析。
pub fn parse_tdx_day_file(
    path: &Path,
    symbol: &str,
    config: TdxDayParseConfig,
) -> Result<Vec<MarketBar>, String> {
    let bytes = fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    parse_tdx_day_bytes(&bytes, symbol, config)
}

/// 从字节切片解析通达信日线数据。
///
/// 每条记录 32 字节，布局为：日期(u32) + 开高低价(4×i32 或 4×f32) + 成交额(f32) + 成交量(i32) + 保留(i32)。
/// 根据 `config.price_format` 决定价格字段按缩放整数还是 f32 解码。
pub fn parse_tdx_day_bytes(
    bytes: &[u8],
    symbol: &str,
    config: TdxDayParseConfig,
) -> Result<Vec<MarketBar>, String> {
    if matches!(
        config.price_format,
        TdxPriceFormat::ScaledInt { scale } if scale <= 0.0
    ) {
        return Err("price scale must be positive".to_string());
    }

    if !bytes.len().is_multiple_of(RECORD_SIZE) {
        return Err(format!(
            "invalid tdx day byte length: {}, record_size: {RECORD_SIZE}",
            bytes.len()
        ));
    }

    let mut bars = Vec::with_capacity(bytes.len() / RECORD_SIZE);

    for chunk in bytes.chunks_exact(RECORD_SIZE) {
        let trade_date =
            i32::try_from(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                .map_err(|_| "trade date overflows i32".to_string())?;
        let (open, high, low, close) = match config.price_format {
            TdxPriceFormat::ScaledInt { scale } => {
                let open_raw = i32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let high_raw = i32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
                let low_raw = i32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
                let close_raw = i32::from_le_bytes([chunk[16], chunk[17], chunk[18], chunk[19]]);
                (
                    f64::from(open_raw) / scale,
                    f64::from(high_raw) / scale,
                    f64::from(low_raw) / scale,
                    f64::from(close_raw) / scale,
                )
            }
            TdxPriceFormat::Float32 => (
                f64::from(f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])),
                f64::from(f32::from_le_bytes([
                    chunk[8], chunk[9], chunk[10], chunk[11],
                ])),
                f64::from(f32::from_le_bytes([
                    chunk[12], chunk[13], chunk[14], chunk[15],
                ])),
                f64::from(f32::from_le_bytes([
                    chunk[16], chunk[17], chunk[18], chunk[19],
                ])),
            ),
        };
        let amount = f64::from(f32::from_le_bytes([
            chunk[20], chunk[21], chunk[22], chunk[23],
        ]));
        let volume = i64::from(i32::from_le_bytes([
            chunk[24], chunk[25], chunk[26], chunk[27],
        ])) * config.volume_multiplier;

        bars.push(MarketBar {
            symbol: symbol.to_string(),
            trade_date,
            open,
            high,
            low,
            close,
            amount,
            volume,
        });
    }

    Ok(bars)
}

#[cfg(test)]
mod tests {
    use super::{parse_tdx_day_bytes, TdxDayParseConfig};

    #[test]
    fn parses_single_scaled_int_record() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&20240102_u32.to_le_bytes());
        bytes.extend_from_slice(&350123_i32.to_le_bytes());
        bytes.extend_from_slice(&351000_i32.to_le_bytes());
        bytes.extend_from_slice(&349900_i32.to_le_bytes());
        bytes.extend_from_slice(&350555_i32.to_le_bytes());
        bytes.extend_from_slice(&(1234567.0_f32).to_le_bytes());
        bytes.extend_from_slice(&12345_i32.to_le_bytes());
        bytes.extend_from_slice(&0_i32.to_le_bytes());

        let bars = parse_tdx_day_bytes(&bytes, "000300.SH", TdxDayParseConfig::scaled_int(100.0))
            .expect("parse should succeed");
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].symbol, "000300.SH");
        assert_eq!(bars[0].trade_date, 20240102);
        assert_eq!(bars[0].open, 3501.23);
        assert_eq!(bars[0].high, 3510.0);
        assert_eq!(bars[0].low, 3499.0);
        assert_eq!(bars[0].close, 3505.55);
        assert_eq!(bars[0].volume, 12345);
    }

    #[test]
    fn parses_single_float_record() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&20260403_u32.to_le_bytes());
        bytes.extend_from_slice(&(14633.0_f32).to_le_bytes());
        bytes.extend_from_slice(&(14770.0_f32).to_le_bytes());
        bytes.extend_from_slice(&(14450.0_f32).to_le_bytes());
        bytes.extend_from_slice(&(14458.0_f32).to_le_bytes());
        bytes.extend_from_slice(&(0.0_f32).to_le_bytes());
        bytes.extend_from_slice(&17_i32.to_le_bytes());
        bytes.extend_from_slice(&0_i32.to_le_bytes());

        let bars = parse_tdx_day_bytes(&bytes, "CNY0", TdxDayParseConfig::float32())
            .expect("parse should succeed");
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].trade_date, 20260403);
        assert_eq!(bars[0].open, 14633.0);
        assert_eq!(bars[0].high, 14770.0);
        assert_eq!(bars[0].low, 14450.0);
        assert_eq!(bars[0].close, 14458.0);
        assert_eq!(bars[0].volume, 17);
    }

    #[test]
    fn parses_single_sox_float_record_on_20260402() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&20260402_u32.to_le_bytes());
        bytes.extend_from_slice(&(7544.93_f32).to_le_bytes());
        bytes.extend_from_slice(&(7843.74_f32).to_le_bytes());
        bytes.extend_from_slice(&(7505.97_f32).to_le_bytes());
        bytes.extend_from_slice(&(7833.39_f32).to_le_bytes());
        bytes.extend_from_slice(&(0.0_f32).to_le_bytes());
        bytes.extend_from_slice(&123_i32.to_le_bytes());
        bytes.extend_from_slice(&0_i32.to_le_bytes());

        let bars = parse_tdx_day_bytes(&bytes, "A_SOX.DS", TdxDayParseConfig::float32())
            .expect("parse should succeed");

        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].symbol, "A_SOX.DS");
        assert_eq!(bars[0].trade_date, 20260402);
        assert!((bars[0].open - 7544.93).abs() < 0.01);
        assert!((bars[0].high - 7843.74).abs() < 0.01);
        assert!((bars[0].low - 7505.97).abs() < 0.01);
        assert!((bars[0].close - 7833.39).abs() < 0.01);
        assert_eq!(bars[0].volume, 123);
    }
}
