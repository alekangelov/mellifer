//! Prices, in euro cents.
//!
//! docs/PLAN_90_DAYS.md: boxes are rented at Hetzner's monthly list price plus 30%,
//! rounded up to a whole euro (CX33 €8.99 -> €12, CCX33 €138.99 -> €181).

/// Markup on top of Hetzner's price, in percent.
pub const MARKUP_PERCENT: i64 = 30;

/// Hetzner's price plus [`MARKUP_PERCENT`], rounded up to a whole euro. Cents in, cents out.
pub fn mellifer_monthly_cents(hetzner_cents: i64) -> i64 {
    let marked = hetzner_cents * (100 + MARKUP_PERCENT); // in 1/100 cent
    let euro = 100 * 100;
    marked.div_euclid(euro) * 100 + if marked.rem_euclid(euro) > 0 { 100 } else { 0 }
}

/// Parse one of Hetzner's decimal price strings ("8.9900000000") into cents,
/// rounding half up. Returns `None` for anything that is not a plain decimal.
pub fn parse_cents(s: &str) -> Option<i64> {
    let s = s.trim();
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if int.is_empty() || !int.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digit = |i: usize| frac.as_bytes().get(i).map_or(0, |b| i64::from(b - b'0'));
    let cents = int.parse::<i64>().ok()? * 100 + digit(0) * 10 + digit(1);
    Some(cents + i64::from(digit(2) >= 5))
}

/// Format cents as `€12.00`.
pub fn format_eur(cents: i64) -> String {
    format!("€{}.{:02}", cents / 100, cents % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_plan_table() {
        // (Hetzner €/mo, Mellifer €/mo) from docs/PLAN_90_DAYS.md.
        for (cost, price) in [
            (899, 1200),
            (1649, 2200),
            (2999, 3900),
            (8649, 11300),
            (13899, 18100),
            (27649, 36000),
            (21400, 27900),
            (25900, 33700),
        ] {
            assert_eq!(mellifer_monthly_cents(cost), price, "cost {cost}");
        }
        assert_eq!(mellifer_monthly_cents(1000), 1300); // exact, no rounding up
        assert_eq!(mellifer_monthly_cents(0), 0);
    }

    #[test]
    fn parses_hetzner_decimals() {
        assert_eq!(parse_cents("8.9900000000"), Some(899));
        assert_eq!(parse_cents("10.6981000000"), Some(1070));
        assert_eq!(parse_cents("10.6940000000"), Some(1069));
        assert_eq!(parse_cents("4"), Some(400));
        assert_eq!(parse_cents("0.0050"), Some(1));
        assert_eq!(parse_cents("abc"), None);
        assert_eq!(parse_cents("-1.00"), None);
        assert_eq!(parse_cents(".5"), None);
    }

    #[test]
    fn formats() {
        assert_eq!(format_eur(1200), "€12.00");
        assert_eq!(format_eur(1069), "€10.69");
    }
}
