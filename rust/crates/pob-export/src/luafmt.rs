//! Number formatting compatible with LuaJIT's `tostring` and `string.format`, so generated
//! files match the Lua exporter's output byte for byte.

/// C `printf("%.{prec}g")`.
pub fn fmt_g(v: f64, prec: usize) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let p = prec.max(1);
    let sci = format!("{:.*e}", p - 1, v);
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if exp < -4 || exp >= p as i32 {
        let m = strip_zeros(mant);
        format!("{}e{}{:02}", m, if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        strip_zeros(&format!("{:.*}", (p as i32 - 1 - exp) as usize, v))
    }
}

fn strip_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

/// LuaJIT `tostring(number)` (`%.14g`).
pub fn tostring(v: f64) -> String {
    fmt_g(v, 14)
}

/// A value passed to a format spec: number or string.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    N(f64),
    S(String),
}

impl Arg {
    pub fn num(&self) -> f64 {
        match self {
            Arg::N(n) => *n,
            Arg::S(s) => s.parse().unwrap_or(0.0),
        }
    }
}

/// `string.format("%" .. spec, arg)` for the specs PoB uses: optional flags (+ - space 0),
/// optional .precision, and one of d i g f s.
pub fn format_spec(spec: &str, arg: &Arg) -> String {
    let conv = spec.chars().last().unwrap_or('s');
    let body = &spec[..spec.len() - conv.len_utf8()];
    let plus = body.contains('+');
    let prec: Option<usize> = body.split_once('.').map(|(_, p)| p.parse().unwrap_or(0));
    let sign = |s: String, neg: bool| if plus && !neg { format!("+{s}") } else { s };
    match conv {
        'd' | 'i' => {
            // LuaJIT truncates toward zero.
            let n = arg.num().trunc() as i64;
            sign(n.to_string(), n < 0)
        }
        'g' => {
            let n = arg.num();
            sign(fmt_g(n, prec.unwrap_or(6)), n.is_sign_negative() && n != 0.0)
        }
        'f' => {
            let n = arg.num();
            sign(format!("{:.*}", prec.unwrap_or(6), n), n < 0.0)
        }
        _ => match arg {
            Arg::S(s) => s.clone(),
            Arg::N(n) => tostring(*n),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn g_matches_c() {
        assert_eq!(fmt_g(0.5, 6), "0.5");
        assert_eq!(fmt_g(1.0, 6), "1");
        assert_eq!(fmt_g(123456.0, 6), "123456");
        assert_eq!(fmt_g(1234567.0, 6), "1.23457e+06");
        assert_eq!(fmt_g(0.0001, 6), "0.0001");
        assert_eq!(fmt_g(0.00001, 6), "1e-05");
        assert_eq!(tostring(992.1), "992.1");
        assert_eq!(tostring(992.0 + 0.1 + 0.1 + 0.1), "992.3");
        assert_eq!(tostring(4080418644.0), "4080418644");
    }
    #[test]
    fn specs() {
        assert_eq!(format_spec("+d", &Arg::N(5.0)), "+5");
        assert_eq!(format_spec("+d", &Arg::N(-5.0)), "-5");
        assert_eq!(format_spec("d", &Arg::N(2.7)), "2");
        assert_eq!(format_spec("g", &Arg::N(0.25)), "0.25");
        assert_eq!(format_spec(".2f", &Arg::N(1.5)), "1.50");
        assert_eq!(format_spec("+g", &Arg::N(1.5)), "+1.5");
    }
}
