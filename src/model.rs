use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Meter {
    pub label: String,
    pub used_percent: f32,
    pub resets_at: Option<OffsetDateTime>,
}

/// Attribution of used shared credit to a reported product. This is not an
/// independent quota window: it has no reset time and must not affect the
/// provider's remaining quota calculation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProductUsage {
    pub label: String,
    pub used_percent: f32,
}

/// Unit for an [`ExtraCredit`] balance. Defaults to USD cents so older IPC
/// snapshots without `unit` deserialize unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CreditUnit {
    /// Currency minor units (e.g. USD cents: `code = "USD"`, `decimals = 2`).
    Currency { code: String, decimals: u8 },
    /// Unitless provider credits scaled by `10^decimals` (e.g. Codex credits).
    Credits { decimals: u8 },
}

impl Default for CreditUnit {
    fn default() -> Self {
        Self::usd()
    }
}

impl CreditUnit {
    pub fn usd() -> Self {
        Self::Currency {
            code: "USD".into(),
            decimals: 2,
        }
    }

    pub fn format(&self, minor: u64) -> String {
        match self {
            Self::Currency { code, decimals } => format_currency(minor, code, *decimals),
            Self::Credits { decimals } => format_credits(minor, *decimals),
        }
    }
}

/// Extra money or credits that pay for usage beyond the included quota.
/// It is kept apart from `meters` so it never changes the remaining quota.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraCredit {
    pub left_cents: Option<u64>,
    pub spent_this_month_cents: Option<u64>,
    #[serde(default)]
    pub unit: CreditUnit,
    #[serde(default)]
    pub unlimited: bool,
}

impl ExtraCredit {
    /// USD-cents extra credit. `None` when there is neither a balance nor
    /// spending to show.
    pub fn new(left_cents: Option<u64>, spent_this_month_cents: Option<u64>) -> Option<Self> {
        Self::with_unit(CreditUnit::usd(), left_cents, spent_this_month_cents)
    }

    /// Extra credit in an explicit currency (`code`, `decimals`). `None` when
    /// there is neither a balance nor spending to show.
    pub fn with_currency(
        code: impl Into<String>,
        decimals: u8,
        left_minor: Option<u64>,
        spent_this_month_minor: Option<u64>,
    ) -> Option<Self> {
        let code = code.into().trim().to_ascii_uppercase();
        if code.is_empty() {
            return None;
        }
        Self::with_unit(
            CreditUnit::Currency {
                code,
                decimals: decimals.min(6),
            },
            left_minor,
            spent_this_month_minor,
        )
    }

    /// Unitless provider credits (e.g. Codex credits). `None` when zero.
    pub fn credits(left_scaled: u64, decimals: u8) -> Option<Self> {
        Self::with_unit(
            CreditUnit::Credits {
                decimals: decimals.min(6),
            },
            Some(left_scaled),
            None,
        )
    }

    /// Explicitly reported unlimited extra credits.
    pub fn unlimited() -> Self {
        Self {
            left_cents: None,
            spent_this_month_cents: None,
            unit: CreditUnit::Credits { decimals: 0 },
            unlimited: true,
        }
    }

    fn with_unit(
        unit: CreditUnit,
        left_cents: Option<u64>,
        spent_this_month_cents: Option<u64>,
    ) -> Option<Self> {
        [left_cents, spent_this_month_cents]
            .iter()
            .any(|minor| minor.is_some_and(|minor| minor > 0))
            .then_some(Self {
                left_cents,
                spent_this_month_cents,
                unit,
                unlimited: false,
            })
    }

    /// Credit available this month: what is left plus what was spent. Unknown
    /// unless both amounts are reported (and not unlimited).
    pub fn total_cents(&self) -> Option<u64> {
        if self.unlimited {
            return None;
        }
        self.left_cents?
            .checked_add(self.spent_this_month_cents?)
            .filter(|total| *total > 0)
    }

    pub fn used_percent(&self) -> Option<f32> {
        let total = self.total_cents()?;
        Some((self.spent_this_month_cents? as f64 / total as f64 * 100.0) as f32)
    }

    pub fn format_amount(&self, minor: u64) -> String {
        self.unit.format(minor)
    }

    pub fn amounts_label(&self) -> String {
        if self.unlimited {
            return "Unlimited".into();
        }
        let left = self
            .left_cents
            .map(|c| format!("{} left", self.format_amount(c)));
        let spent = self
            .spent_this_month_cents
            .filter(|cents| *cents > 0)
            .map(|c| format!("{} spent this month", self.format_amount(c)));
        let parts: Vec<_> = left.into_iter().chain(spent).collect();
        parts.join(" · ")
    }
}

pub fn dollars(cents: u64) -> String {
    format_currency(cents, "USD", 2)
}

fn format_scaled_fixed(minor: u64, decimals: u8) -> String {
    let decimals = decimals.min(6);
    if decimals == 0 {
        return minor.to_string();
    }
    let scale = 10_u64.pow(decimals as u32);
    format!(
        "{}.{:0width$}",
        minor / scale,
        minor % scale,
        width = decimals as usize
    )
}

fn format_currency(minor: u64, code: &str, decimals: u8) -> String {
    let amount = format_scaled_fixed(minor, decimals);
    match code {
        "USD" => format!("${amount}"),
        "EUR" => format!("€{amount}"),
        "GBP" => format!("£{amount}"),
        "JPY" => format!("¥{amount}"),
        _ => format!("{amount} {code}"),
    }
}

fn format_credits(minor: u64, decimals: u8) -> String {
    let decimals = decimals.min(6);
    let (amount, is_one) = if decimals == 0 {
        (minor.to_string(), minor == 1)
    } else {
        let scale = 10_u64.pow(decimals as u32);
        let whole = minor / scale;
        let frac = minor % scale;
        if frac == 0 {
            (whole.to_string(), whole == 1)
        } else {
            let formatted = format!("{whole}.{:0width$}", frac, width = decimals as usize);
            (formatted.trim_end_matches('0').to_owned(), false)
        }
    };
    if is_one {
        format!("{amount} credit")
    } else {
        format!("{amount} credits")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Live,
    Stale,
    Reconnect,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderCard {
    pub id: String,
    pub short_name: String,
    pub plan: Option<String>,
    pub price: Option<String>,
    pub meters: Vec<Meter>,
    /// Optional product-level attribution for a shared meter. Older IPC
    /// snapshots do not include it, so they remain readable.
    #[serde(default)]
    pub usage_breakdown: Vec<ProductUsage>,
    /// Label of the meter that `usage_breakdown` splits, when the provider
    /// reports several windows and only one of them has attribution.
    #[serde(default)]
    pub breakdown_window: Option<String>,
    /// Absent from older IPC snapshots, like `usage_breakdown`.
    #[serde(default)]
    pub extra_credit: Option<ExtraCredit>,
    pub status: Status,
    pub detail: String,
    pub link: String,
    pub fetched_at: Option<OffsetDateTime>,
}

impl ProviderCard {
    pub fn effective_status(&self, interval_secs: u64) -> Status {
        if self.status == Status::Live
            && self.fetched_at.is_some_and(|at| {
                (OffsetDateTime::now_utc() - at).whole_seconds() > interval_secs as i64
            })
        {
            Status::Stale
        } else {
            self.status
        }
    }

    /// Index of the tightest known window: the meter with the highest used
    /// share. The first reported meter wins a tie.
    pub fn tightest_meter_index(&self) -> Option<usize> {
        (0..self.meters.len()).rev().max_by(|&a, &b| {
            self.meters[a]
                .used_percent
                .total_cmp(&self.meters[b].used_percent)
        })
    }

    pub fn tightest_meter(&self) -> Option<&Meter> {
        self.tightest_meter_index().map(|index| &self.meters[index])
    }

    /// The used share of the tightest known window, exactly as its meter shows it.
    pub fn used(&self) -> Option<f32> {
        (self.status == Status::Live)
            .then(|| self.tightest_meter().map(|meter| meter.used_percent))
            .flatten()
    }

    pub fn remaining(&self) -> Option<f32> {
        // The tightest known window determines how much usable quota remains.
        self.used().map(|used| 100.0 - used)
    }
}

pub fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

/// For schemas explicitly expressed in percent (e.g. Claude utilization).
pub fn percent100(value: &Value) -> Option<f32> {
    number(value)
        .filter(|n| (0.0..=100.0).contains(n))
        .map(|n| n as f32)
}

/// For legacy schemas accepting either a fraction or percent. Explicit percent
/// fields must use percent100: the value 1 in those fields means one percent.
pub fn percent(value: &Value) -> Option<f32> {
    let n = number(value)?;
    percent100(&Value::from(if (0.0..=1.0).contains(&n) {
        n * 100.0
    } else {
        n
    }))
}

pub fn timestamp(value: &Value) -> Option<OffsetDateTime> {
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    if let Some(seconds) = value.get("seconds") {
        return number(seconds).and_then(|n| OffsetDateTime::from_unix_timestamp(n as i64).ok());
    }
    if let Some(n) = number(value) {
        let seconds = if n.abs() >= 1e12 { n / 1000.0 } else { n };
        return OffsetDateTime::from_unix_timestamp(seconds as i64).ok();
    }
    OffsetDateTime::parse(value.as_str()?, &Rfc3339).ok()
}

/// Whole-percent label for a used share. Ties round half up (50.5 shows as
/// 51%). A positive share that rounds to 0 shows "<1%".
pub fn percentage_label(percent: f32) -> String {
    whole_percent_label(percent, percent.round())
}

/// `whole` is the rounded value to show for the `exact` share.
pub(crate) fn whole_percent_label(exact: f32, whole: f32) -> String {
    let whole = whole.clamp(0.0, 100.0);
    if exact > 0.0 && whole == 0.0 {
        "<1%".into()
    } else {
        format!("{whole:.0}%")
    }
}

pub const RESETS_SOON: &str = "Resets soon";

pub fn duration_label(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds >= 86400 {
        format!("{}d {}h", seconds / 86400, seconds % 86400 / 3600)
    } else if seconds >= 3600 {
        format!("{}h {}m", seconds / 3600, seconds % 3600 / 60)
    } else if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

pub fn reset_countdown_label(resets_at: OffsetDateTime, now: OffsetDateTime) -> String {
    let seconds = (resets_at - now).whole_seconds();
    if seconds <= 0 {
        RESETS_SOON.into()
    } else {
        duration_label(seconds)
    }
}

pub fn reset_detail_label(resets_at: OffsetDateTime, now: OffsetDateTime) -> String {
    let seconds = (resets_at - now).whole_seconds();
    if seconds <= 0 {
        RESETS_SOON.into()
    } else {
        format!("Resets in {}", duration_label(seconds))
    }
}

/// Strip mode-contradicting polarity words ("Remaining", "Used") and adjacent
/// or trailing "Limit" filler from a meter label while preserving meaningful
/// words and whole-word boundaries (e.g. "Auto usage", "Unlimited").
pub fn sanitize_meter_label(raw: &str) -> String {
    raw.split('·')
        .map(sanitize_meter_segment)
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn is_separator_token(token: &str) -> bool {
    matches!(token, "-" | "–" | "—" | ":" | "/")
}

fn sanitize_meter_segment(segment: &str) -> String {
    let mut tokens: Vec<&str> = Vec::new();
    for token in segment.split_whitespace() {
        if token.eq_ignore_ascii_case("remaining") || token.eq_ignore_ascii_case("used") {
            if tokens
                .last()
                .is_some_and(|prev| prev.eq_ignore_ascii_case("limit"))
            {
                tokens.pop();
            }
            continue;
        }
        tokens.push(token);
    }
    while tokens
        .last()
        .is_some_and(|token| token.eq_ignore_ascii_case("limit") || is_separator_token(token))
    {
        tokens.pop();
    }
    let start = tokens
        .iter()
        .position(|token| !is_separator_token(token))
        .unwrap_or(tokens.len());
    tokens[start..].join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_is_never_zero_and_known_scales_are_unambiguous() {
        for v in [json!(null), json!("?"), json!(-1), json!(101)] {
            assert_eq!(percent(&v), None);
        }
        assert_eq!(percent(&json!("0.42")), Some(42.0));
        assert_eq!(percent(&json!(42)), Some(42.0));
        assert_eq!(percent100(&json!(1)), Some(1.0));
        assert_eq!(percent(&json!(0)), Some(0.0));
    }

    #[test]
    fn percentage_label_rounds_half_up_like_provider_web_views() {
        for (percent, expected) in [
            (50.5, "51%"),
            (49.5, "50%"),
            (0.5, "1%"),
            (99.5, "100%"),
            (100.0, "100%"),
            (50.4, "50%"),
            (0.4, "<1%"),
            (0.0, "0%"),
        ] {
            assert_eq!(percentage_label(percent), expected, "{percent}");
        }
    }

    #[test]
    fn timestamp_shapes_agree() {
        let expected = timestamp(&json!(1770000000));
        for v in [
            json!({"seconds":"1770000000"}),
            json!(1770000000000_i64),
            json!("2026-02-02T02:40:00Z"),
        ] {
            assert_eq!(timestamp(&v), expected);
        }
        assert_eq!(timestamp(&json!("")), None);
        assert_eq!(timestamp(&json!({"seconds":"bad"})), None);
    }

    #[test]
    fn old_ipc_snapshot_defaults_missing_product_breakdown() {
        let card: ProviderCard = serde_json::from_value(json!({
            "id": "grok",
            "short_name": "Grok",
            "plan": null,
            "price": null,
            "meters": [],
            "status": "Live",
            "detail": "",
            "link": "https://grok.com/",
            "fetched_at": null
        }))
        .unwrap();
        assert!(card.usage_breakdown.is_empty());
        assert_eq!(card.breakdown_window, None);
        assert_eq!(card.extra_credit, None);
    }

    #[test]
    fn extra_credit_total_is_left_plus_spent_when_both_are_known() {
        for (left, spent, total, used) in [
            (Some(7500), Some(2500), Some(10_000), Some(25.0)),
            (Some(1250), Some(0), Some(1250), Some(0.0)),
            (Some(0), Some(705), Some(705), Some(100.0)),
            (Some(1250), None, None, None),
            (None, Some(705), None, None),
        ] {
            let credit = ExtraCredit::new(left, spent).unwrap();
            assert_eq!(credit.total_cents(), total);
            assert_eq!(credit.used_percent(), used);
        }
    }

    #[test]
    fn extra_credit_label_shows_only_reported_amounts() {
        for (left, spent, expected) in [
            (
                Some(1250),
                Some(705),
                Some("$12.50 left · $7.05 spent this month"),
            ),
            (Some(1250), Some(0), Some("$12.50 left")),
            (Some(1250), None, Some("$12.50 left")),
            (
                Some(0),
                Some(705),
                Some("$0.00 left · $7.05 spent this month"),
            ),
            (None, Some(5), Some("$0.05 spent this month")),
            (Some(0), Some(0), None),
            (None, None, None),
        ] {
            assert_eq!(
                ExtraCredit::new(left, spent)
                    .map(|credit| credit.amounts_label())
                    .as_deref(),
                expected
            );
        }
    }

    #[test]
    fn extra_credit_supports_currencies_unitless_credits_unlimited_and_legacy_ipc() {
        let legacy: ExtraCredit =
            serde_json::from_value(json!({"left_cents": 1250, "spent_this_month_cents": 705}))
                .unwrap();
        assert_eq!(legacy, ExtraCredit::new(Some(1250), Some(705)).unwrap());
        assert_eq!(
            legacy.amounts_label(),
            "$12.50 left · $7.05 spent this month"
        );

        let eur = ExtraCredit::with_currency("eur", 2, Some(2500), Some(500)).unwrap();
        assert_eq!(eur.format_amount(2500), "€25.00");
        assert_eq!(eur.amounts_label(), "€25.00 left · €5.00 spent this month");
        assert_eq!(eur.total_cents(), Some(3000));

        let gbp = ExtraCredit::with_currency("GBP", 2, Some(1050), None).unwrap();
        assert_eq!(gbp.amounts_label(), "£10.50 left");

        let jpy = ExtraCredit::with_currency("JPY", 0, Some(5000), Some(1000)).unwrap();
        assert_eq!(jpy.amounts_label(), "¥5000 left · ¥1000 spent this month");

        let cad = ExtraCredit::with_currency("CAD", 2, Some(1250), None).unwrap();
        assert_eq!(cad.amounts_label(), "12.50 CAD left");

        assert_eq!(ExtraCredit::with_currency(" ", 2, Some(100), None), None);
        assert_eq!(ExtraCredit::with_currency("EUR", 2, Some(0), Some(0)), None);

        assert_eq!(
            ExtraCredit::credits(76676, 2).unwrap().amounts_label(),
            "766.76 credits left"
        );
        assert_eq!(
            ExtraCredit::credits(76650, 2).unwrap().amounts_label(),
            "766.5 credits left"
        );
        assert_eq!(
            ExtraCredit::credits(10000, 2).unwrap().amounts_label(),
            "100 credits left"
        );
        assert_eq!(
            ExtraCredit::credits(100, 2).unwrap().amounts_label(),
            "1 credit left"
        );
        assert_eq!(ExtraCredit::credits(0, 2), None);

        let unlimited = ExtraCredit::unlimited();
        assert_eq!(unlimited.amounts_label(), "Unlimited");
        assert_eq!(unlimited.total_cents(), None);
        assert_eq!(unlimited.used_percent(), None);
    }

    #[test]
    fn product_attribution_does_not_change_shared_quota_remaining() {
        let card = ProviderCard {
            id: "grok".into(),
            short_name: "Grok".into(),
            plan: None,
            price: None,
            meters: vec![Meter {
                label: "Weekly".into(),
                used_percent: 72.0,
                resets_at: None,
            }],
            usage_breakdown: vec![
                ProductUsage {
                    label: "Build".into(),
                    used_percent: 70.0,
                },
                ProductUsage {
                    label: "GrokChat".into(),
                    used_percent: 1.0,
                },
            ],
            breakdown_window: None,
            extra_credit: None,
            status: Status::Live,
            detail: String::new(),
            link: String::new(),
            fetched_at: None,
        };
        assert_eq!(card.remaining(), Some(28.0));
    }

    #[test]
    fn reset_helpers_format_passed_imminent_and_future_timestamps_without_altering_duration_label()
    {
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        for offset in [
            time::Duration::seconds(-60),
            time::Duration::milliseconds(-500),
            time::Duration::ZERO,
            time::Duration::milliseconds(500),
            time::Duration::milliseconds(999),
        ] {
            let resets_at = now + offset;
            assert_eq!(reset_countdown_label(resets_at, now), "Resets soon");
            assert_eq!(reset_detail_label(resets_at, now), "Resets soon");
        }
        assert_eq!(
            reset_countdown_label(now + time::Duration::seconds(1), now),
            "1s"
        );
        assert_eq!(
            reset_detail_label(now + time::Duration::seconds(1), now),
            "Resets in 1s"
        );
        assert_eq!(
            reset_countdown_label(now + time::Duration::hours(1), now),
            "1h 0m"
        );
        assert_eq!(
            reset_detail_label(now + time::Duration::hours(1), now),
            "Resets in 1h 0m"
        );
        // `duration_label` stays unchanged for `last_updated_label` and Codex window labels.
        assert_eq!(duration_label(0), "0s");
        assert_eq!(duration_label(-5), "0s");
    }

    #[test]
    fn sanitize_meter_label_strips_polarity_and_filler_while_preserving_meaningful_words() {
        for (raw, expected) in [
            ("Weekly", "Weekly"),
            ("5h", "5h"),
            ("Gemini · 5h", "Gemini · 5h"),
            ("Claude / GPT · Weekly", "Claude / GPT · Weekly"),
            ("Five Hour Limit Remaining", "Five Hour"),
            ("Daily limit remaining", "Daily"),
            ("Burst LIMIT USED", "Burst"),
            ("Custom Remaining", "Custom"),
            ("Custom Used", "Custom"),
            ("Weekly Limit", "Weekly"),
            (
                "Gemini Models · Five Hour Limit Remaining",
                "Gemini Models · Five Hour",
            ),
            ("Gemini · Limit Remaining", "Gemini"),
            ("Gemini   ·   5h  ", "Gemini · 5h"),
            ("Burst - Remaining", "Burst"),
            ("Remaining - Burst", "Burst"),
            ("Burst Limit - Remaining", "Burst"),
            ("Rate limit 5h", "Rate limit 5h"),
            ("Auto usage", "Auto usage"),
            ("Reported plan usage", "Reported plan usage"),
            ("Unlimited", "Unlimited"),
            ("Reused quota", "Reused quota"),
            ("Limit Remaining", ""),
            ("Remaining", ""),
            ("Used", ""),
            ("Limit", ""),
            ("   ·  Remaining  · ", ""),
        ] {
            assert_eq!(sanitize_meter_label(raw), expected, "{raw}");
        }
    }
}
