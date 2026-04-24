pub mod domain;
pub mod infrastructure;

/// 返回应用程序名称。
pub fn app_name() -> &'static str {
    "tdx_converter"
}
