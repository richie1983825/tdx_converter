use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::domain::market_bar::MarketBar;

/// 公司行动类型枚举，支持分红和拆股两种类型。
#[derive(Clone, Debug, PartialEq)]
pub enum CorporateActionKind {
    Dividend {
        cash_dividend_per_10: f64,
        rights_price: f64,
        bonus_shares_per_10: f64,
        rights_shares_per_10: f64,
    },
    Split {
        ratio: f64,
    },
}

/// 公司行动记录，包含除权除息日和行动类型。
#[derive(Clone, Debug, PartialEq)]
pub struct CorporateAction {
    pub trade_date: i32,
    pub kind: CorporateActionKind,
}

/// 通达信 gbbq 文件的解密后原始记录。
#[derive(Clone, Debug, PartialEq)]
struct GbbqRecord {
    market: u8,
    code: String,
    trade_date: i32,
    category: u8,
    field1: f64,
    field2: f64,
    field3: f64,
    field4: f64,
}

/// 从通达信 vipdoc 目录加载公司行动数据，按标的符号分组返回。
///
/// 读取 gbbq 文件并解密，将记录转换为 CorporateAction，按 `代码.市场` 格式
/// （如 `512890.SH`）分组，每组内按交易日期排序。
/// 若 gbbq 文件不存在则返回空 HashMap。
pub fn load_corporate_actions_by_symbol(
    source_root: &Path,
) -> Result<HashMap<String, Vec<CorporateAction>>, String> {
    let Some(gbbq_path) = resolve_gbbq_path(source_root) else {
        return Ok(HashMap::new());
    };
    if !gbbq_path.exists() {
        return Ok(HashMap::new());
    }

    let records = read_gbbq_records(&gbbq_path)?;
    let mut actions_by_symbol: HashMap<String, Vec<CorporateAction>> = HashMap::new();

    for record in records {
        let suffix = match record.market {
            0 => "SZ",
            1 => "SH",
            _ => continue,
        };

        let Some(action) = corporate_action_from_record(&record) else {
            continue;
        };

        actions_by_symbol
            .entry(format!("{}.{}", record.code, suffix))
            .or_default()
            .push(action);
    }

    for actions in actions_by_symbol.values_mut() {
        actions.sort_by_key(|action| action.trade_date);
    }

    Ok(actions_by_symbol)
}

/// 根据K线数据和公司行动列表，构建后复权因子序列。
///
/// 从最新日期向最早日期遍历：事件日之后的因子为 1.0，事件日之前根据
/// 公司行动类型（分红/拆股）累乘复权比率。返回与 bars 等长的因子数组。
pub fn build_backward_adjustment_factors(
    bars: &[MarketBar],
    actions: &[CorporateAction],
) -> Vec<f64> {
    if bars.is_empty() {
        return Vec::new();
    }

    let mut actions_by_date: HashMap<i32, Vec<&CorporateAction>> = HashMap::new();
    for action in actions {
        actions_by_date
            .entry(action.trade_date)
            .or_default()
            .push(action);
    }

    let mut factors = vec![1.0; bars.len()];
    let mut cumulative_factor = 1.0;
    let mut end = bars.len();

    while end > 0 {
        let date = bars[end - 1].trade_date;
        let mut start = end - 1;
        while start > 0 && bars[start - 1].trade_date == date {
            start -= 1;
        }

        for factor in &mut factors[start..end] {
            *factor = cumulative_factor;
        }

        if start > 0 {
            if let Some(date_actions) = actions_by_date.get(&date) {
                let prev_close = bars[start - 1].close;
                for action in date_actions {
                    if let Some(ratio) = backward_ratio_for_action(action, prev_close) {
                        cumulative_factor *= ratio;
                    }
                }
            }
        }

        end = start;
    }

    factors
}

/// 将解密后的 gbbq 原始记录转换为 CorporateAction。
///
/// category=1 为分红，category=11/12 为拆股，其他类别忽略。
fn corporate_action_from_record(record: &GbbqRecord) -> Option<CorporateAction> {
    let kind = match record.category {
        1 => CorporateActionKind::Dividend {
            cash_dividend_per_10: record.field1,
            rights_price: record.field2,
            bonus_shares_per_10: record.field3,
            rights_shares_per_10: record.field4,
        },
        11 | 12 => {
            if record.field3 <= 0.0 {
                return None;
            }
            CorporateActionKind::Split {
                ratio: record.field3,
            }
        }
        _ => return None,
    };

    Some(CorporateAction {
        trade_date: record.trade_date,
        kind,
    })
}

/// 计算单个公司行动的后复权比率。
///
/// 对于分红：比率 = (前收盘 - 每股现金分红 + 配股价×配股比例) / (前收盘 × (1 + 送股比例 + 配股比例))
/// 对于拆股：比率 = 1 / 拆股比例
fn backward_ratio_for_action(action: &CorporateAction, prev_close: f64) -> Option<f64> {
    if prev_close <= 0.0 {
        return None;
    }

    match &action.kind {
        CorporateActionKind::Dividend {
            cash_dividend_per_10,
            rights_price,
            bonus_shares_per_10,
            rights_shares_per_10,
        } => {
            let cash_per_share = cash_dividend_per_10 / 10.0;
            let bonus_ratio = bonus_shares_per_10 / 10.0;
            let rights_ratio = rights_shares_per_10 / 10.0;
            let numerator = prev_close - cash_per_share + rights_price * rights_ratio;
            let denominator = prev_close * (1.0 + bonus_ratio + rights_ratio);
            if numerator <= 0.0 || denominator <= 0.0 {
                None
            } else {
                Some(numerator / denominator)
            }
        }
        CorporateActionKind::Split { ratio } => {
            if *ratio <= 0.0 {
                None
            } else {
                Some(1.0 / ratio)
            }
        }
    }
}

/// 根据 vipdoc 目录路径推导 gbbq 文件路径。
///
/// gbbq 文件位于 vipdoc 的同级目录下的 `T0002/hq_cache/gbbq`。
fn resolve_gbbq_path(source_root: &Path) -> Option<PathBuf> {
    let vipdoc_root = if source_root.file_name().and_then(|value| value.to_str()) == Some("vipdoc")
    {
        source_root.to_path_buf()
    } else {
        source_root.join("vipdoc")
    };

    vipdoc_root
        .parent()
        .map(|parent| parent.join("T0002").join("hq_cache").join("gbbq"))
}

/// 读取并解密通达信 gbbq 文件，返回解密后的记录列表。
///
/// gbbq 文件采用自定义加密算法，使用内置密钥进行 16 轮 Feistel 解密。
/// 每条记录 29 字节，包含市场代码、交易日期、类别和四个浮点字段。
fn read_gbbq_records(path: &Path) -> Result<Vec<GbbqRecord>, String> {
    let content = fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    if content.len() < 4 {
        return Err(format!("{}: file too small", path.display()));
    }

    let count = read_u32(&content, 0)? as usize;
    let key = parse_key_bytes()?;
    let mut data_offset = 4usize;
    let mut records = Vec::with_capacity(count);

    for _ in 0..count {
        if data_offset + 29 > content.len() {
            return Err(format!(
                "{}: truncated gbbq payload at offset {}",
                path.display(),
                data_offset
            ));
        }

        let mut clear = Vec::with_capacity(29);
        for _ in 0..3 {
            let mut num = read_u32(&key, 0x44)? ^ read_u32(&content, data_offset)?;
            let mut num_old = read_u32(&content, data_offset + 4)?;

            for round in (1..=16).rev() {
                let key_offset = round * 4;
                let part1 = read_u32(&key, (((num & 0x00ff_0000) >> 16) as usize) * 4 + 0x448)?;
                let part2 = read_u32(&key, ((num >> 24) as usize) * 4 + 0x48)?;
                let part3 = read_u32(&key, (((num & 0x0000_ff00) >> 8) as usize) * 4 + 0x848)?;
                let part4 = read_u32(&key, ((num & 0x0000_00ff) as usize) * 4 + 0xC48)?;
                let round_key = read_u32(&key, key_offset)?;

                let mut mixed = part1.wrapping_add(part2);
                mixed ^= part3;
                mixed = mixed.wrapping_add(part4);
                mixed ^= round_key;

                let previous_num = num;
                num = num_old ^ mixed;
                num_old = previous_num;
            }

            num_old ^= read_u32(&key, 0)?;
            clear.extend_from_slice(&num_old.to_le_bytes());
            clear.extend_from_slice(&num.to_le_bytes());
            data_offset += 8;
        }

        clear.extend_from_slice(&content[data_offset..data_offset + 5]);
        data_offset += 5;

        records.push(parse_record(&clear)?);
    }

    Ok(records)
}

/// 将解密后的 29 字节数据解析为 GbbqRecord。
fn parse_record(clear: &[u8]) -> Result<GbbqRecord, String> {
    if clear.len() != 29 {
        return Err(format!("invalid gbbq clear record length: {}", clear.len()));
    }

    let market = clear[0];
    let code = std::str::from_utf8(&clear[1..8])
        .map_err(|err| format!("invalid gbbq code utf8: {err}"))?
        .trim_end_matches('\0')
        .to_string();
    let trade_date =
        i32::try_from(read_u32(clear, 8)?).map_err(|_| "gbbq date overflow".to_string())?;
    let category = clear[12];
    let field1 = f64::from(read_f32(clear, 13)?);
    let field2 = f64::from(read_f32(clear, 17)?);
    let field3 = f64::from(read_f32(clear, 21)?);
    let field4 = f64::from(read_f32(clear, 25)?);

    Ok(GbbqRecord {
        market,
        code,
        trade_date,
        category,
        field1,
        field2,
        field3,
        field4,
    })
}

/// 从字节切片的指定偏移处读取小端序 u32。
fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| format!("read_u32 out of range at offset {offset}"))?;
    let mut raw = [0_u8; 4];
    raw.copy_from_slice(slice);
    Ok(u32::from_le_bytes(raw))
}

/// 从字节切片的指定偏移处读取小端序 f32。
fn read_f32(bytes: &[u8], offset: usize) -> Result<f32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| format!("read_f32 out of range at offset {offset}"))?;
    let mut raw = [0_u8; 4];
    raw.copy_from_slice(slice);
    Ok(f32::from_le_bytes(raw))
}

/// 从内置的十六进制文本文件解析 gbbq 解密密钥字节序列。
fn parse_key_bytes() -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for part in include_str!("tdx_gbbq_key_hex.txt").split_whitespace() {
        let byte = u8::from_str_radix(part, 16)
            .map_err(|err| format!("invalid gbbq key byte {part}: {err}"))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{build_backward_adjustment_factors, CorporateAction, CorporateActionKind};
    use crate::domain::market_bar::MarketBar;

    #[test]
    fn applies_split_factor_before_event_date() {
        let bars = vec![
            bar(20211022, 1.639),
            bar(20211025, 0.801),
            bar(20211026, 0.796),
        ];
        let actions = vec![CorporateAction {
            trade_date: 20211025,
            kind: CorporateActionKind::Split { ratio: 2.0 },
        }];

        let factors = build_backward_adjustment_factors(&bars, &actions);
        assert_eq!(factors, vec![0.5, 1.0, 1.0]);
    }

    #[test]
    fn applies_cash_dividend_factor_before_event_date() {
        let bars = vec![bar(20240119, 3.0), bar(20240122, 2.9), bar(20240123, 2.95)];
        let actions = vec![CorporateAction {
            trade_date: 20240122,
            kind: CorporateActionKind::Dividend {
                cash_dividend_per_10: 1.0,
                rights_price: 0.0,
                bonus_shares_per_10: 0.0,
                rights_shares_per_10: 0.0,
            },
        }];

        let factors = build_backward_adjustment_factors(&bars, &actions);
        assert!((factors[0] - (2.9 / 3.0)).abs() < 1e-9);
        assert_eq!(factors[1], 1.0);
        assert_eq!(factors[2], 1.0);
    }

    fn bar(trade_date: i32, close: f64) -> MarketBar {
        MarketBar {
            symbol: "512890.SH".to_string(),
            trade_date,
            open: close,
            high: close,
            low: close,
            close,
            amount: 0.0,
            volume: 0,
        }
    }
}
