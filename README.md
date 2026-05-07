# tdx_converter

将通达信（TDX）日线 `.day` 文件转换为 Parquet 格式，支持前复权和后复权价格调整。

## 功能

- 解析通达信二进制日线文件（32 字节定长记录），提取 OHLCV 数据
- 支持缩放整数和 IEEE 754 单精度浮点两种价格编码格式
- 自动解密 `gbbq` 文件，获取分红、拆股等公司行动数据，计算前后复权因子
- 输出三种 Parquet 文件：原始数据（含复权因子列）、前复权（qfq）、后复权（hfq）
- Parquet 文件附带 Pandas 兼容元数据，`trade_date` 以 Datetime 索引存储，可在 Python 中直接用于量化分析

## 用法

```bash
tdx_converter <stock> [--source <dir>] [--output <dir>]
```

### 参数

| 参数 | 说明 |
|------|------|
| `stock` | 日线文件前缀，格式为市场前缀+代码，如 `sh588200`（上海）、`sz159325`（深圳） |
| `--source` | 通达信 vipdoc 目录路径，默认 `/mnt/c/new_tdx64/vipdoc` |
| `--output` | 输出目录，默认 `parquets` |

### 示例

```bash
tdx_converter sh512890
tdx_converter sz159325 --source /mnt/d/tdx/vipdoc --output ./data
```

### 输出

在输出目录下生成三个文件，以 `sh512890` 为例：

- `512890.SH.parquet` — 原始数据（含 `adj_factor` 列）
- `512890.SH_qfq.parquet` — 前复权数据
- `512890.SH_hfq.parquet` — 后复权数据

## 运行

```bash
cargo run -- <stock> [--source <dir>] [--output <dir>]
cargo test
```

## 目录结构

```
src/
├── main.rs                                  # 程序入口，CLI 参数解析与流程编排
├── lib.rs                                   # 库入口
├── domain/
│   └── market_bar.rs                        # MarketBar 数据模型（symbol, trade_date, OHLCV）
└── infrastructure/
    ├── tdx_day_parser.rs                    # 通达信 .day 文件解析器
    ├── tdx_gbbq.rs                          # gbbq 公司行动数据解密与复权因子计算
    ├── tdx_gbbq_key_hex.txt                 # gbbq 解密内置密钥
    └── parquet_bar_writer.rs                # Parquet 文件写入（Arrow/Parquet）
```
