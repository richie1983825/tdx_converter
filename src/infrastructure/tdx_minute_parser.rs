use std::fs;
use std::path::Path;

use crate::domain::market_bar::MinuteBar;

const MINUTE_RECORD_SIZE: usize = 32;

/// 解析通达信分钟线文件（.lc1 为 1 分钟，.lc5 为 5 分钟）。
///
/// 每条记录 32 字节，布局为：
///   日期(u16, LE) + 分钟数(u16, LE) + OHLC(4×f32) + 成交额(f32) + 成交量(i32) + 保留(i32)
///
/// 日期编码公式：`(year - 2004) * 2048 + month * 100 + day`
pub fn parse_tdx_minute_file(path: &Path, symbol: &str) -> Result<Vec<MinuteBar>, String> {
    let bytes = fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    parse_tdx_minute_bytes(&bytes, symbol)
}

/// 从字节切片解析通达信分钟线数据。
pub fn parse_tdx_minute_bytes(bytes: &[u8], symbol: &str) -> Result<Vec<MinuteBar>, String> {
    if bytes.len() % MINUTE_RECORD_SIZE != 0 {
        return Err(format!(
            "invalid minute data byte length: {}, record_size: {MINUTE_RECORD_SIZE}",
            bytes.len()
        ));
    }

    let mut bars = Vec::with_capacity(bytes.len() / MINUTE_RECORD_SIZE);

    for chunk in bytes.chunks_exact(MINUTE_RECORD_SIZE) {
        let raw_date = u16::from_le_bytes([chunk[0], chunk[1]]);
        let minute = i32::from(u16::from_le_bytes([chunk[2], chunk[3]]));

        let trade_date = decode_minute_date(raw_date)?;
        let open = f64::from(f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        let high = f64::from(f32::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11],
        ]));
        let low = f64::from(f32::from_le_bytes([
            chunk[12], chunk[13], chunk[14], chunk[15],
        ]));
        let close = f64::from(f32::from_le_bytes([
            chunk[16], chunk[17], chunk[18], chunk[19],
        ]));
        let amount = f64::from(f32::from_le_bytes([
            chunk[20], chunk[21], chunk[22], chunk[23],
        ]));
        let volume = i64::from(i32::from_le_bytes([
            chunk[24], chunk[25], chunk[26], chunk[27],
        ]));

        bars.push(MinuteBar {
            symbol: symbol.to_string(),
            trade_date,
            trade_time: minute,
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

/// 将通达信分钟线日期编码解码为 YYYYMMDD 格式。
///
/// 编码：`(year - 2004) * 2048 + month * 100 + day`
fn decode_minute_date(raw: u16) -> Result<i32, String> {
    let year = i32::from(raw) / 2048 + 2004;
    let remainder = i32::from(raw) % 2048;
    let month = remainder / 100;
    let day = remainder % 100;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(format!(
            "invalid minute date: raw={raw}, derived {year}-{month:02}-{day:02}"
        ));
    }

    Ok(year * 10000 + month * 100 + day)
}

#[cfg(test)]
mod tests {
    use super::{decode_minute_date, parse_tdx_minute_bytes};

    #[test]
    fn decodes_date_correctly() {
        assert_eq!(decode_minute_date(0xa270).unwrap(), 20240624);
        assert_eq!(decode_minute_date(0xb079).unwrap(), 20260121);
    }

    #[test]
    fn parses_single_minute_record() {
        let mut bytes = Vec::new();
        // date: 2026-01-21 → (26-4)*2048 + 1*100 + 21 = 45177 = 0xb079
        bytes.extend_from_slice(&0xb079_u16.to_le_bytes());
        // minute: 09:31 = 571 = 0x023b
        bytes.extend_from_slice(&0x023b_u16.to_le_bytes());
        bytes.extend_from_slice(&(1.1601_f32).to_le_bytes()); // open
        bytes.extend_from_slice(&(1.1610_f32).to_le_bytes()); // high
        bytes.extend_from_slice(&(1.1590_f32).to_le_bytes()); // low
        bytes.extend_from_slice(&(1.1605_f32).to_le_bytes()); // close
        bytes.extend_from_slice(&(28615000.0_f32).to_le_bytes()); // amount
        bytes.extend_from_slice(&24647808_i32.to_le_bytes()); // volume
        bytes.extend_from_slice(&0_i32.to_le_bytes()); // reserved

        let bars = parse_tdx_minute_bytes(&bytes, "512890.SH").expect("parse should succeed");
        assert_eq!(bars.len(), 1);
        let b = &bars[0];
        assert_eq!(b.symbol, "512890.SH");
        assert_eq!(b.trade_date, 20260121);
        assert_eq!(b.trade_time, 571);
        assert!((b.open - 1.1601).abs() < 1e-6);
        assert!((b.high - 1.1610).abs() < 1e-6);
        assert!((b.low - 1.1590).abs() < 1e-6);
        assert!((b.close - 1.1605).abs() < 1e-6);
        assert!((b.amount - 28615000.0).abs() < 1.0);
        assert_eq!(b.volume, 24647808);
    }
}
