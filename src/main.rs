use std::path::PathBuf;

use thiserror::Error;

use infrastructure::parquet_bar_writer::{
    write_backward_adjusted_market_bars_to_parquet,
    write_forward_adjusted_market_bars_to_parquet,
    write_market_bars_with_adj_factors_to_parquet,
};
use infrastructure::tdx_day_parser::{parse_tdx_day_file, TdxDayParseConfig};
use infrastructure::tdx_gbbq::{build_backward_adjustment_factors, load_corporate_actions_by_symbol};

mod domain;
mod infrastructure;

/// 默认通达信 vipdoc 目录路径。
const DEFAULT_SOURCE_ROOT: &str = "/mnt/c/new_tdx64/vipdoc";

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
///
/// 支持格式：sh 开头为上海市场（SH），sz 开头为深圳市场（SZ）。
fn resolve_stock_info(prefix: &str) -> Result<StockInfo, MarketDataError> {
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
    let relative_input = format!("{market_lower}/lday/{lower}.day");

    Ok(StockInfo {
        symbol,
        relative_input,
    })
}

/// 程序入口：解析命令行参数并执行通达信日线数据到 Parquet 的转换。
///
/// 用法：`tdx_converter <stock> [--source <dir>] [--output <dir>]`
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: tdx_converter <stock> [--source <dir>] [--output <dir>]");
        eprintln!();
        eprintln!("  stock: Day file prefix (e.g. sh588200, sz159325)");
        eprintln!("  --source <dir>: TDX vipdoc directory (default: /mnt/c/new_tdx64/vipdoc)");
        eprintln!("  --output <dir>: Output directory (default: parquets)");
        std::process::exit(1);
    }

    let stock = &args[1];
    let mut source_root = DEFAULT_SOURCE_ROOT.to_string();
    let mut output_dir = "parquets".to_string();

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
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

    let stock_info = match resolve_stock_info(stock) {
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

    let input_path = source_path.join(&stock_info.relative_input);
    if !input_path.exists() {
        eprintln!("Error: input file not found: {}", input_path.display());
        std::process::exit(1);
    }

    let bars = match parse_tdx_day_file(
        &input_path,
        &stock_info.symbol,
        TdxDayParseConfig::scaled_int(1000.0),
    ) {
        Ok(bars) => bars,
        Err(err) => {
            eprintln!("Error: parse failed: {err}");
            std::process::exit(1);
        }
    };

    let corporate_actions = load_corporate_actions_by_symbol(&source_path).unwrap_or_default();
    let adj_factors = corporate_actions
        .get(&stock_info.symbol)
        .map(|actions| build_backward_adjustment_factors(&bars, actions))
        .unwrap_or_else(|| vec![1.0; bars.len()]);

    let output_root = PathBuf::from(&output_dir);

    let raw_path = output_root.join(format!("{}.parquet", stock_info.symbol));
    let qfq_path = output_root.join(format!("{}_qfq.parquet", stock_info.symbol));
    let hfq_path = output_root.join(format!("{}_hfq.parquet", stock_info.symbol));

    if let Err(err) = write_market_bars_with_adj_factors_to_parquet(&raw_path, &bars, &adj_factors)
    {
        eprintln!("Error: write raw parquet failed: {err}");
        std::process::exit(1);
    }
    if let Err(err) =
        write_forward_adjusted_market_bars_to_parquet(&qfq_path, &bars, &adj_factors)
    {
        eprintln!("Error: write qfq parquet failed: {err}");
        std::process::exit(1);
    }
    if let Err(err) =
        write_backward_adjusted_market_bars_to_parquet(&hfq_path, &bars, &adj_factors)
    {
        eprintln!("Error: write hfq parquet failed: {err}");
        std::process::exit(1);
    }

    println!(
        "{}: {} rows -> {}, {}, {}",
        stock_info.symbol,
        bars.len(),
        raw_path.display(),
        qfq_path.display(),
        hfq_path.display()
    );
}

#[cfg(test)]
mod tests {
    use super::resolve_stock_info;

    #[test]
    fn resolves_sh_stock() {
        let info = resolve_stock_info("sh588200").expect("sh prefix should resolve");
        assert_eq!(info.symbol, "588200.SH");
        assert_eq!(info.relative_input, "sh/lday/sh588200.day");
    }

    #[test]
    fn resolves_sz_stock() {
        let info = resolve_stock_info("sz159325").expect("sz prefix should resolve");
        assert_eq!(info.symbol, "159325.SZ");
        assert_eq!(info.relative_input, "sz/lday/sz159325.day");
    }

    #[test]
    fn rejects_invalid_prefix() {
        let err = resolve_stock_info("588200").expect_err("bare code should fail");
        assert!(err.to_string().contains("invalid stock prefix"));
    }

    #[test]
    fn rejects_empty_code() {
        let err = resolve_stock_info("sh").expect_err("empty code should fail");
        assert!(err.to_string().contains("code part is empty"));
    }
}
