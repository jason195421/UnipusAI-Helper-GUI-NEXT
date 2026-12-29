//! 模拟 Python 字符串 / 数值格式化行为的小工具，供模板逐字复刻时使用。
//!
//! Python 的 s[:n] 按 Unicode 码点切片，而 Rust 的 &s[..n] 按字节切片，切在多字节
//! 字符中间会 panic；模板里大量出现 [:400]、[:900]、[:12000] 这类写法，因此统一走
//! 这里提供的码点安全版本。

/// 等价于 Python 的 s[:n]：取前 n 个 Unicode 码点（不足则整串返回）。
pub(crate) fn chars_head(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// 等价于 Python 的 len(s)：Unicode 码点数（不是字节数）。
#[cfg(test)]
pub(crate) fn chars_len(s: &str) -> usize {
    s.chars().count()
}

/// 等价于 Python 的 f"{value:g}"：6 位有效数字，去掉尾随零与小数点；
/// 数量级超出 [-4, 6) 时改用科学计数法（如 1e-05、1.23457e+06）。
///
/// 口语稿提示里的"上次录音得 {score:g} 分"用到它。
pub(crate) fn format_general(value: f64) -> String {
    if !value.is_finite() {
        return if value.is_nan() {
            "nan".to_owned()
        } else if value > 0.0 {
            "inf".to_owned()
        } else {
            "-inf".to_owned()
        };
    }
    // 先用 6 位有效数字的科学计数法确定数量级，形如 "8.50000e1"。
    let sci = format!("{value:.5e}");
    let (mantissa, exp_text) = match sci.split_once('e') {
        Some(pair) => pair,
        None => return sci,
    };
    let exp: i32 = match exp_text.parse() {
        Ok(exp) => exp,
        Err(_) => return sci,
    };
    if (-4..6).contains(&exp) {
        // 定点表示：小数位数 = 6 - 1 - 数量级
        let decimals = (5 - exp).max(0) as usize;
        let mut text = format!("{:.*}", decimals, value);
        if text.contains('.') {
            while text.ends_with('0') {
                text.pop();
            }
            if text.ends_with('.') {
                text.pop();
            }
        }
        text
    } else {
        // 科学计数法：尾数去掉尾随零，指数至少两位并带符号
        let mut mantissa = mantissa
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned();
        if mantissa.is_empty() || mantissa == "-" {
            mantissa.push('0');
        }
        format!(
            "{mantissa}e{}{:02}",
            if exp < 0 { '-' } else { '+' },
            exp.abs()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_counts_code_points_not_bytes() {
        let s = "汉字abc";
        assert_eq!(chars_head(s, 2), "汉字");
        assert_eq!(chars_head(s, 5), s);
        assert_eq!(chars_head(s, 99), s);
        assert_eq!(chars_len(s), 5);
        assert_eq!(chars_head("", 3), "");
    }

    #[test]
    fn general_format_matches_python_g() {
        assert_eq!(format_general(85.0), "85");
        assert_eq!(format_general(87.5), "87.5");
        assert_eq!(format_general(92.3333333), "92.3333");
        assert_eq!(format_general(100.0), "100");
        assert_eq!(format_general(0.0), "0");
        assert_eq!(format_general(0.5), "0.5");
        assert_eq!(format_general(0.0012345678), "0.00123457");
        assert_eq!(format_general(999999.5), "1e+06");
        assert_eq!(format_general(1234567.0), "1.23457e+06");
        assert_eq!(format_general(1e-5), "1e-05");
        assert_eq!(format_general(-0.0), "-0");
        assert_eq!(format_general(f64::NAN), "nan");
        assert_eq!(format_general(f64::INFINITY), "inf");
    }
}
