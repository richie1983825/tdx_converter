use std::path::PathBuf;

use thiserror::Error;

use infrastructure::parquet_bar_writer::{
    write_backward_adjusted_market_bars_to_parquet,
    write_forward_adjusted_market_bars_to_parquet,
    write_market_bars_with_adj_factors_to_parquet,
    write_minute_bars_to_parquet,
};
use infrastructure::tdx_day_parser::{parse_tdx_day_file, TdxDayParseConfig};
use infrastructure::tdx_gbbq::{build_backward_adjustment_factors, load_corporate_actions_by_symbol};
use infrastructure::tdx_minute_parser::parse_tdx_minute_file;

mod domain;
mod infrastructure;

/// 默认通达信 vipdoc 目录路径。
const DEFAULT_SOURCE_ROOT: &str = "/mnt/c/new_tdx64/vipdoc";

/// 频率类型。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Freq {
    Day,
    Min1,
    Min5,
}

impl Freq {
    /// 返回该频率在 vipdoc 下的子目录名和文件扩展名。
    fn dir_and_ext(self) -> (&'static str, &'static str) {
        match self {
            Freq::Day => ("lday", "day"),
            Freq::Min1 => ("minline", "lc1"),
            Freq::Min5 => ("fzline", "lc5"),
        }
    }

    /// 返回输出文件名的频率后缀。
    fn output_suffix(self) -> &'static str {
        match self {
            Freq::Day => "",
            Freq::Min1 => "_1min",
            Freq::Min5 => "_5min",
        }
    }

    fn from_arg(s: &str) -> Option<Self> {
        match s {
            "day" => Some(Freq::Day),
            "1min" => Some(Freq::Min1),
            "5min" => Some(Freq::Min5),
            _ => None,
        }
    }
}

/// 市场数据处理的统一错误类型。
#[derive(Debug, Error)]
pub enum MarketDataError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("path not found: {0}")]
    PathNotFound(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("parquet error: {0}")]
    Parquet(String),
}

/// 从股票日文件前缀解析出的股票信息。
#[derive(Debug)]
struct StockInfo {
    /// 完整符号（如 588200.SH）
    symbol: String,
    /// 相对于 vipdoc 的输入路径（如 sh/lday/sh588200.day）
    relative_input: String,
}

/// 从日文件前缀（如 sh588200）解析股票信息。
fn resolve_stock_info(prefix: &str, freq: Freq) -> Result<StockInfo, MarketDataError> {
    let lower = prefix.trim().to_ascii_lowercase();

    let (market, code) = if let Some(code) = lower.strip_prefix("sh") {
        ("SH", code.to_string())
    } else if let Some(code) = lower.strip_prefix("sz") {
        ("SZ", code.to_string())
    } else {
        return Err(MarketDataError::Parse(format!(
            "invalid stock prefix: {prefix}; expected format like sh588200 or sz159325"
        )));
    };

    if code.is_empty() {
        return Err(MarketDataError::Parse(format!(
            "invalid stock prefix: {prefix}; code part is empty"
        )));
    }

    let market_lower = market.to_ascii_lowercase();
    let symbol = format!("{code}.{market}");
    let (subdir, ext) = freq.dir_and_ext();
    let relative_input = format!("{market_lower}/{subdir}/{lower}.{ext}");

    Ok(StockInfo {
        symbol,
        relative_input,
    })
}

fn format_date(trade_date: i32) -> String {
    let year = trade_date / 10000;
    let month = (trade_date % 10000) / 100;
    let day = trade_date % 100;
    format!("{year}-{month:02}-{day:02}")
}

/// 转换日线数据。
fn convert_day(
    source_path: &PathBuf,
    stock_info: &StockInfo,
    output_dir: &str,
) -> Result<(), MarketDataError> {
    let input_path = source_path.join(&stock_info.relative_input);
    if !input_path.exists() {
        eprintln!("Error: input file not found: {}", input_path.display());
        std::process::exit(1);
    }

    let bars = parse_tdx_day_file(
        &input_path,
        &stock_info.symbol,
        TdxDayParseConfig::scaled_int(1000.0),
    )
    .map_err(|e| MarketDataError::Parse(e))?;

    let corporate_actions = load_corporate_actions_by_symbol(source_path).unwrap_or_default();
    let adj_factors = corporate_actions
        .get(&stock_info.symbol)
        .map(|actions| build_backward_adjustment_factors(&bars, actions))
        .unwrap_or_else(|| vec![1.0; bars.len()]);

    let output_root = PathBuf::from(output_dir);

    let raw_path = output_root.join(format!("{}.parquet", stock_info.symbol));
    let qfq_path = output_root.join(format!("{}_qfq.parquet", stock_info.symbol));
    let hfq_path = output_root.join(format!("{}_hfq.parquet", stock_info.symbol));

    write_market_bars_with_adj_factors_to_parquet(&raw_path, &bars, &adj_factors)
        .map_err(|e| MarketDataError::Parquet(e))?;
    write_forward_adjusted_market_bars_to_parquet(&qfq_path, &bars, &adj_factors)
        .map_err(|e| MarketDataError::Parquet(e))?;
    write_backward_adjusted_market_bars_to_parquet(&hfq_path, &bars, &adj_factors)
        .map_err(|e| MarketDataError::Parquet(e))?;

    let begin = format_date(bars.first().map(|b| b.trade_date).unwrap_or(0));
    let end = format_date(bars.last().map(|b| b.trade_date).unwrap_or(0));
    println!(
        "{} ({} ~ {}): {} rows -> {}, {}, {}",
        stock_info.symbol,
        begin,
        end,
        bars.len(),
        raw_path.display(),
        qfq_path.display(),
        hfq_path.display()
    );
    Ok(())
}

/// 转换分钟线数据。
fn convert_minute(
    source_path: &PathBuf,
    stock_info: &StockInfo,
    output_dir: &str,
    freq: Freq,
) -> Result<(), MarketDataError> {
    let input_path = source_path.join(&stock_info.relative_input);
    if !input_path.exists() {
        eprintln!("Error: input file not found: {}", input_path.display());
        std::process::exit(1);
    }

    let bars = parse_tdx_minute_file(&input_path, &stock_info.symbol)
        .map_err(|e| MarketDataError::Parse(e))?;

    let output_root = PathBuf::from(output_dir);
    let out_path = output_root.join(format!("{}{}.parquet", stock_info.symbol, freq.output_suffix()));

    write_minute_bars_to_parquet(&out_path, &bars)
        .map_err(|e| MarketDataError::Parquet(e))?;

    let begin = format_date(bars.first().map(|b| b.trade_date).unwrap_or(0));
    let end = format_date(bars.last().map(|b| b.trade_date).unwrap_or(0));
    println!(
        "{} ({} ~ {}): {} rows -> {}",
        stock_info.symbol,
        begin,
        end,
        bars.len(),
        out_path.display()
    );
    Ok(())
}

/// 程序入口：解析命令行参数并执行通达信数据到 Parquet 的转换。
///
/// 用法：`tdx_converter <stock> [--freq day|1min|5min] [--source <dir>] [--output <dir>]`
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: tdx_converter <stock> [--freq day|1min|5min] [--source <dir>] [--output <dir>]");
        eprintln!();
        eprintln!("  stock: File prefix (e.g. sh588200, sz159325)");
        eprintln!("  --freq: Frequency (day, 1min, 5min; default: day)");
        eprintln!("  --source <dir>: TDX vipdoc directory (default: /mnt/c/new_tdx64/vipdoc)");
        eprintln!("  --output <dir>: Output directory (default: parquets)");
        std::process::exit(1);
    }

    let stock = &args[1];
    let mut source_root = DEFAULT_SOURCE_ROOT.to_string();
    let mut output_dir = "parquets".to_string();
    let mut freq = Freq::Day;

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--freq" => {
                i += 1;
                let val = args.get(i).cloned().unwrap_or_else(|| {
                    eprintln!("Error: --freq requires day, 1min, or 5min");
                    std::process::exit(1);
                });
                freq = Freq::from_arg(&val).unwrap_or_else(|| {
                    eprintln!("Error: invalid freq '{val}'; expected day, 1min, or 5min");
                    std::process::exit(1);
                });
            }
            "--source" => {
                i += 1;
                source_root = args.get(i).cloned().unwrap_or_else(|| {
                    eprintln!("Error: --source requires a directory path");
                    std::process::exit(1);
                });
            }
            "--output" => {
                i += 1;
                output_dir = args.get(i).cloned().unwrap_or_else(|| {
                    eprintln!("Error: --output requires a directory path");
                    std::process::exit(1);
                });
            }
            _ => {
                eprintln!("Error: unknown argument: {}", args[i]);
                std::process::exit(1);
            }
        }
        i += 1;
    }

    let stock_info = match resolve_stock_info(stock, freq) {
        Ok(info) => info,
        Err(err) => {
            eprintln!("Error: {err}");
            std::process::exit(1);
        }
    };

    let source_path = PathBuf::from(&source_root);
    if !source_path.exists() {
        eprintln!("Error: source root not found: {}", source_path.display());
        std::process::exit(1);
    }

    match freq {
        Freq::Day => {
            if let Err(err) = convert_day(&source_path, &stock_info, &output_dir) {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
        }
        Freq::Min1 | Freq::Min5 => {
            if let Err(err) = convert_minute(&source_path, &stock_info, &output_dir, freq) {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{resolve_stock_info, Freq};

    #[test]
    fn resolves_sh_stock_day() {
        let info = resolve_stock_info("sh588200", Freq::Day).expect("sh prefix should resolve");
        assert_eq!(info.symbol, "588200.SH");
        assert_eq!(info.relative_input, "sh/lday/sh588200.day");
    }

    #[test]
    fn resolves_sz_stock_day() {
        let info = resolve_stock_info("sz159325", Freq::Day).expect("sz prefix should resolve");
        assert_eq!(info.symbol, "159325.SZ");
        assert_eq!(info.relative_input, "sz/lday/sz159325.day");
    }

    #[test]
    fn resolves_sh_stock_1min() {
        let info = resolve_stock_info("sh512890", Freq::Min1).expect("sh prefix should resolve");
        assert_eq!(info.symbol, "512890.SH");
        assert_eq!(info.relative_input, "sh/minline/sh512890.lc1");
    }

    #[test]
    fn resolves_sh_stock_5min() {
        let info = resolve_stock_info("sh512890", Freq::Min5).expect("sh prefix should resolve");
        assert_eq!(info.symbol, "512890.SH");
        assert_eq!(info.relative_input, "sh/fzline/sh512890.lc5");
    }

    #[test]
    fn rejects_invalid_prefix() {
        let err = resolve_stock_info("588200", Freq::Day).expect_err("bare code should fail");
        assert!(err.to_string().contains("invalid stock prefix"));
    }

    #[test]
    fn rejects_empty_code() {
        let err = resolve_stock_info("sh", Freq::Day).expect_err("empty code should fail");
        assert!(err.to_string().contains("code part is empty"));
    }
}
