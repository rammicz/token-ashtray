use super::*;
use crate::model::{ExtraCredit, number, percent100, timestamp};
use serde_json::json;
use std::{collections::HashSet, io::Write};
pub struct Claude;
const D: Descriptor = Descriptor {
    id: "claude",
    name: "Claude",
    link: "https://claude.ai/settings/usage",
    login: "Run `claude`, then `/login`.",
};
const USAGE: &str = "https://api.anthropic.com/api/oauth/usage";
const PROFILE: &str = "https://api.anthropic.com/api/oauth/profile";
const PREPAID_ORIGIN: &str = "https://api.anthropic.com";
const REFRESH: &str = "https://platform.claude.com/v1/oauth/token";
const AUXILIARY_TIMEOUT: Duration = Duration::from_secs(10);

fn discover_at(path: PathBuf, diagnostic: &mut impl Write) -> Result<Credentials> {
    let credentials = Credentials::load(path.clone(), D, vec!["claudeAiOauth".into()])?;
    let _ = writeln!(diagnostic, "Claude credentials: {}", path.display());
    Ok(credentials)
}

fn build_refresh_body(credentials: &Credentials) -> Result<RefreshBody> {
    let refresh = credentials.refresh(D)?;
    let scope = credentials
        .object()
        .get("scopes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_else(|| "user:profile user:inference".into());
    Ok(RefreshBody::Json(json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh,
        "client_id": "9d1c250a-e61b-44d9-88ed-5944d1962f5e",
        "scope": scope,
    })))
}

#[cfg(test)]
fn refresh_body(credentials: &Credentials) -> Result<Option<RefreshBody>> {
    if !credentials.near_expiry() {
        return Ok(None);
    }
    build_refresh_body(credentials).map(Some)
}

/// Auxiliary OAuth GET (profile or prepaid credits). Returns `None` on any
/// failure so usage meters still render.
async fn fetch_auxiliary_at(
    client: &Client,
    credentials: &Credentials,
    endpoint: &str,
) -> Option<Value> {
    let access = credentials.access(D).ok()?;
    response(
        client
            .get(endpoint)
            .bearer_auth(access)
            .header("anthropic-beta", "oauth-2025-04-20")
            .timeout(AUXILIARY_TIMEOUT)
            .send()
            .await,
        endpoint,
        D,
    )
    .await
    .ok()
}

async fn fetch_at(
    client: &Client,
    credentials: &mut Credentials,
    usage_endpoint: &str,
    profile_endpoint: &str,
    prepaid_origin: Option<&str>,
    refresh_endpoint: &str,
    no_proxy_refresh: bool,
) -> Result<Value> {
    let mut payload = fetch_with_reactive_refresh(
        credentials,
        RefreshTarget {
            descriptor: D,
            endpoint: refresh_endpoint,
            camel_case: true,
            no_proxy: no_proxy_refresh,
        },
        build_refresh_body,
        |token| async move {
            response(
                client
                    .get(usage_endpoint)
                    .bearer_auth(token)
                    .header("anthropic-beta", "oauth-2025-04-20")
                    .send()
                    .await,
                usage_endpoint,
                D,
            )
            .await
        },
    )
    .await?;
    let cached = credentials
        .object()
        .get("subscriptionType")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let profile = fetch_auxiliary_at(client, credentials, profile_endpoint).await;
    if let Some(plan) = profile.as_ref().and_then(plan_from_profile).or(cached) {
        payload["_plan"] = json!(plan);
    }
    if let Some(origin) = prepaid_origin
        && payload["spend"]["balance"].is_null()
        && let Some(org_uuid) = profile.as_ref().and_then(org_uuid_from_profile)
    {
        let prepaid_endpoint = format!(
            "{}/api/oauth/organizations/{org_uuid}/prepaid/credits",
            origin.trim_end_matches('/')
        );
        if let Some(prepaid) = fetch_auxiliary_at(client, credentials, &prepaid_endpoint).await {
            payload["_prepaid"] = prepaid;
        }
    }
    Ok(payload)
}

fn plan_from_profile(profile: &Value) -> Option<String> {
    let org = &profile["organization"];
    org.get("plan_display_name")
        .and_then(Value::as_str)
        .filter(|plan| !plan.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            org.get("organization_type")
                .and_then(Value::as_str)
                .and_then(|tier| tier.strip_prefix("claude_").map(str::to_owned))
        })
}

fn org_uuid_from_profile(profile: &Value) -> Option<&str> {
    let uuid = clean_text(profile["organization"].get("uuid"))?;
    (!uuid.is_empty()
        && uuid.len() <= 128
        && uuid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then_some(uuid)
}

#[async_trait]
impl Provider for Claude {
    fn descriptor(&self) -> Descriptor {
        D
    }
    fn discover(&self) -> Result<Credentials> {
        discover_at(
            home().join(".claude/.credentials.json"),
            &mut std::io::stderr().lock(),
        )
    }
    async fn fetch(&self, client: &Client, credentials: &mut Credentials) -> Result<Value> {
        fetch_at(
            client,
            credentials,
            USAGE,
            PROFILE,
            Some(PREPAID_ORIGIN),
            REFRESH,
            false,
        )
        .await
    }
    fn parse(&self, payload: &Value) -> Result<Usage> {
        let mut meters = Vec::new();
        let mut seen = HashSet::new();
        for (key, label) in [
            ("seven_day", "Weekly"),
            ("five_hour", "5h"),
            ("seven_day_opus", "Opus weekly"),
            ("seven_day_sonnet", "Sonnet weekly"),
            ("seven_day_oauth_apps", "OAuth apps weekly"),
            ("seven_day_cowork", "Cowork weekly"),
        ] {
            if let Some(meter) = quota_meter(label, &payload[key]) {
                seen.insert(meter.label.to_ascii_lowercase());
                meters.push(meter);
            }
        }
        if let Some(limits) = payload.get("limits").and_then(Value::as_array) {
            for entry in limits {
                if let Some(meter) = limit_meter(entry)
                    && seen.insert(meter.label.to_ascii_lowercase())
                {
                    meters.push(meter);
                }
            }
        }
        if let Some(weekly_index) = meters
            .iter()
            .position(|meter| meter.label.eq_ignore_ascii_case("Weekly"))
            && weekly_index != 0
        {
            let weekly = meters.remove(weekly_index);
            meters.insert(0, weekly);
        }
        if meters.is_empty() {
            return Err(D.invalid());
        }
        let usage_breakdown = if seen.contains("weekly") {
            weekly_breakdown(&payload["seven_day_breakdown"])
        } else {
            vec![]
        };
        Ok(Usage {
            meters,
            plan: string_at(payload, &["_plan"]),
            breakdown_window: (!usage_breakdown.is_empty()).then(|| "Weekly".into()),
            usage_breakdown,
            extra_credit: extra_credit(payload),
            ..Default::default()
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MoneyAmount {
    minor: u64,
    currency: String,
    decimals: u8,
}

impl MoneyAmount {
    fn same_unit(&self, other: &Self) -> bool {
        self.currency == other.currency && self.decimals == other.decimals
    }
}

fn parse_decimals(value: Option<&Value>) -> u8 {
    value
        .and_then(Value::as_u64)
        .and_then(|d| u8::try_from(d).ok())
        .filter(|d| *d <= 6)
        .unwrap_or(2)
}

fn money_object(value: &Value) -> Option<MoneyAmount> {
    let obj = value.as_object()?;
    let minor = obj
        .get("amount_minor")
        .and_then(number)
        .filter(|n| *n >= 0.0)?
        .round() as u64;
    let currency = clean_text(obj.get("currency"))
        .unwrap_or("USD")
        .to_ascii_uppercase();
    let decimals = parse_decimals(obj.get("exponent").or_else(|| obj.get("decimal_places")));
    Some(MoneyAmount {
        minor,
        currency,
        decimals,
    })
}

fn prepaid_balance(prepaid: &Value) -> Option<MoneyAmount> {
    if let Some(money) = money_object(&prepaid["balance"]["money"]) {
        return Some(money);
    }
    let minor = prepaid
        .get("amount")
        .and_then(number)
        .filter(|n| *n >= 0.0)?
        .round() as u64;
    let currency = clean_text(prepaid.get("currency"))
        .unwrap_or("USD")
        .to_ascii_uppercase();
    Some(MoneyAmount {
        minor,
        currency,
        decimals: 2,
    })
}

/// Extra usage / usage credits from `spend`, `extra_usage`, and optional
/// `/prepaid/credits`. Kept apart from `meters` so it never changes the
/// remaining quota, and returns `None` when disabled/empty.
fn extra_credit(payload: &Value) -> Option<ExtraCredit> {
    let spend = &payload["spend"];
    let extra = &payload["extra_usage"];

    let spend_enabled = spend.get("enabled").and_then(Value::as_bool);
    let spend_used = money_object(&spend["used"]).or_else(|| money_object(&spend["spent"]));
    let spend_limit = money_object(&spend["limit"])
        .or_else(|| money_object(&spend["cap"]))
        .filter(|m| m.minor > 0);
    let spend_balance = money_object(&spend["balance"]);

    let extra_enabled = extra.get("is_enabled").and_then(Value::as_bool);
    let extra_currency = clean_text(extra.get("currency"))
        .unwrap_or("USD")
        .to_ascii_uppercase();
    let extra_decimals = parse_decimals(extra.get("decimal_places"));
    let extra_used = extra
        .get("used_credits")
        .and_then(number)
        .filter(|n| *n >= 0.0)
        .map(|n| MoneyAmount {
            minor: n.round() as u64,
            currency: extra_currency.clone(),
            decimals: extra_decimals,
        });
    let extra_limit = extra
        .get("monthly_limit")
        .and_then(number)
        .filter(|n| *n > 0.0)
        .map(|n| MoneyAmount {
            minor: n.round() as u64,
            currency: extra_currency,
            decimals: extra_decimals,
        });

    let enabled = spend_enabled.unwrap_or(false) || extra_enabled.unwrap_or(false);
    let spent = spend_used
        .as_ref()
        .filter(|m| m.minor > 0)
        .cloned()
        .or(extra_used)
        .or(spend_used);
    let limit = spend_limit.or(extra_limit);
    let prepaid = prepaid_balance(&payload["_prepaid"]).filter(|m| m.minor > 0);
    let balance = spend_balance.or(prepaid);

    if enabled && let Some(lim) = limit {
        let matching_spent = spent
            .as_ref()
            .filter(|s| s.same_unit(&lim))
            .map(|s| s.minor);
        let left = lim.minor.saturating_sub(matching_spent.unwrap_or(0));
        return ExtraCredit::with_currency(lim.currency, lim.decimals, Some(left), matching_spent);
    }

    if let Some(bal) = balance {
        let matching_spent = spent
            .as_ref()
            .filter(|s| s.same_unit(&bal))
            .map(|s| s.minor);
        if let Some(credit) =
            ExtraCredit::with_currency(bal.currency, bal.decimals, Some(bal.minor), matching_spent)
        {
            return Some(credit);
        }
    }

    spent
        .filter(|s| s.minor > 0)
        .and_then(|s| ExtraCredit::with_currency(s.currency, s.decimals, None, Some(s.minor)))
}

/// Products that used part of the weekly limit. `percent_of_limit` is the share
/// of the limit; `percent` is only the share of what was used.
fn weekly_breakdown(breakdown: &Value) -> Vec<ProductUsage> {
    breakdown["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(ProductUsage {
                label: clean_text(row.get("display_name"))?.to_owned(),
                used_percent: percent100(&row["percent_of_limit"]).filter(|used| *used > 0.0)?,
            })
        })
        .collect()
}

fn limit_meter(entry: &Value) -> Option<Meter> {
    let used_percent = entry
        .get("percent")
        .filter(|value| !value.is_null())
        .or_else(|| entry.get("utilization"))
        .and_then(percent100)?;
    let label = limit_label(entry)?;
    let resets_at = ["resets_at", "reset_at"]
        .into_iter()
        .find_map(|key| entry.get(key).and_then(timestamp));
    Some(Meter {
        label,
        used_percent,
        resets_at,
    })
}

fn clean_text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty() && !text.eq_ignore_ascii_case("<redacted>"))
}

fn limit_scope(scope: Option<&Value>) -> Option<&str> {
    let scope = scope?;
    if let Some(direct) = clean_text(Some(scope)) {
        return Some(direct);
    }
    let model = scope.get("model");
    [
        model.and_then(|m| m.get("display_name")),
        scope.get("display_name"),
        model.and_then(|m| m.get("name")),
        model.and_then(|m| m.get("id")),
        scope.get("surface"),
        scope.get("name"),
    ]
    .into_iter()
    .find_map(clean_text)
}

fn limit_label(entry: &Value) -> Option<String> {
    let kind = clean_text(entry.get("kind"));
    let scope = limit_scope(entry.get("scope"))
        .map(format_scope)
        .map(|text| crate::model::sanitize_meter_label(&text))
        .filter(|text| !text.is_empty());
    let scope = scope.as_deref();
    let name = clean_text(entry.get("name"));

    for field in [kind, name].into_iter().flatten() {
        let key = normalize_key(field);
        if matches!(key.as_str(), "extra_usage" | "spend") {
            return None;
        }
        if let Some(label) = canonical_kind_label(&key, scope) {
            return Some(label);
        }
    }

    if let Some(name) = name {
        let sanitized = crate::model::sanitize_meter_label(name);
        if !sanitized.is_empty() {
            return Some(with_scope(scope, &sanitized, false));
        }
    }
    if let Some(kind) = kind {
        let humanized = crate::model::sanitize_meter_label(&humanize_words(kind));
        if !humanized.is_empty() {
            return Some(with_scope(scope, &humanized, true));
        }
    }
    scope.map(str::to_owned)
}

fn with_scope(scope: Option<&str>, text: &str, capitalize_unprefixed: bool) -> String {
    match scope {
        Some(scope)
            if !text
                .to_ascii_lowercase()
                .contains(&scope.to_ascii_lowercase()) =>
        {
            format!("{scope} {text}")
        }
        _ if capitalize_unprefixed => capitalize_first(text),
        _ => text.to_owned(),
    }
}

fn canonical_kind_label(key: &str, scope: Option<&str>) -> Option<String> {
    let base = key
        .strip_suffix("_all")
        .or_else(|| key.strip_suffix("_scoped"))
        .unwrap_or(key);
    match base {
        "five_hour" | "5h" | "5_hour" | "5_hours" | "session" | "session_5h" => {
            Some(scope.map_or_else(|| "5h".into(), |scope| format!("{scope} 5h")))
        }
        "seven_day" | "7d" | "7_day" | "7_days" | "weekly" => {
            Some(scope.map_or_else(|| "Weekly".into(), |scope| format!("{scope} weekly")))
        }
        "seven_day_opus" | "opus_weekly" => Some(format!("{} weekly", scope.unwrap_or("Opus"))),
        "seven_day_sonnet" | "sonnet_weekly" => {
            Some(format!("{} weekly", scope.unwrap_or("Sonnet")))
        }
        "seven_day_cowork" | "cowork_weekly" => {
            Some(format!("{} weekly", scope.unwrap_or("Cowork")))
        }
        "seven_day_oauth_apps" | "oauth_apps_weekly" => {
            Some(format!("{} weekly", scope.unwrap_or("OAuth apps")))
        }
        _ => None,
    }
}

fn normalize_key(raw: &str) -> String {
    raw.split(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '_' | '-'))
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

fn format_scope(scope: &str) -> String {
    match normalize_key(scope).as_str() {
        "oauth_apps" => "OAuth apps".into(),
        "cowork" => "Cowork".into(),
        "opus" => "Opus".into(),
        "sonnet" => "Sonnet".into(),
        "haiku" => "Haiku".into(),
        _ => {
            if scope.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
                capitalize_first(&humanize_words(scope))
            } else {
                scope.to_owned()
            }
        }
    }
}

fn humanize_words(raw: &str) -> String {
    raw.split(['_', ' '])
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Status;

    #[test]
    fn discovery_logs_only_matched_path_without_changing_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let bytes = br#"{"claudeAiOauth":{"accessToken":"sentinel-access-secret","refreshToken":"sentinel-refresh-secret"},"untouched":{"value":42}}"#;
        std::fs::write(&path, bytes).unwrap();
        let mut diagnostic = Vec::new();
        discover_at(path.clone(), &mut diagnostic).unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let emitted = String::from_utf8(diagnostic).unwrap();
        assert_eq!(emitted, format!("Claude credentials: {}\n", path.display()));
        assert!(!emitted.contains("sentinel-access-secret"));
        assert!(!emitted.contains("sentinel-refresh-secret"));
    }

    #[test]
    fn missing_oauth_object_requests_reconnect_without_logging_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let bytes = br#"{"other":{"accessToken":"sentinel-other-secret"}}"#;
        std::fs::write(&path, bytes).unwrap();
        let mut diagnostic = Vec::new();
        let error = match discover_at(path.clone(), &mut diagnostic) {
            Ok(_) => panic!("missing Claude login was accepted"),
            Err(error) => error,
        };
        assert_eq!(error.status, Status::Reconnect);
        assert!(diagnostic.is_empty());
        assert!(!error.message.contains("sentinel-other-secret"));
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn expiry_gate_skips_valid_login_and_catches_near_or_past_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let now_ms = || time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
        let mut diagnostic = Vec::new();
        // The gate refreshes within 60 s of expiry. Each case reads the clock
        // when it writes, and the just-outside case leaves slack for a slow machine.
        for (offset_seconds, should_refresh) in [(3600, false), (75, false), (30, true), (-5, true)]
        {
            std::fs::write(
                &path,
                json!({"claudeAiOauth":{"accessToken":"sentinel-access-secret","expiresAt":now_ms() + offset_seconds * 1000}}).to_string(),
            )
            .unwrap();
            let credentials = discover_at(path.clone(), &mut diagnostic).unwrap();
            assert_eq!(
                credentials.near_expiry(),
                should_refresh,
                "offset {offset_seconds}"
            );
            let prepared = refresh_body(&credentials);
            if should_refresh {
                assert_eq!(prepared.err().unwrap().status, Status::Reconnect);
            } else {
                assert!(prepared.unwrap().is_none(), "offset {offset_seconds}");
            }
        }
        std::fs::write(
            &path,
            json!({"claudeAiOauth":{
                "accessToken":"sentinel-access-secret",
                "refreshToken":"sentinel-refresh-secret",
                "expiresAt":now_ms() + 30_000,
                "scopes":["user:profile"]
            }})
            .to_string(),
        )
        .unwrap();
        let credentials = discover_at(path, &mut Vec::new()).unwrap();
        let Some(RefreshBody::Json(body)) = refresh_body(&credentials).unwrap() else {
            panic!("near-expiry Claude login did not prepare a refresh");
        };
        assert_eq!(body["refresh_token"], "sentinel-refresh-secret");
        assert_eq!(body["scope"], "user:profile");
    }

    #[test]
    fn rotated_claude_tokens_preserve_unrelated_root_and_nested_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let bytes = br#"{"other":{"keep":true},"claudeAiOauth":{"accessToken":"sentinel-old-access","refreshToken":"sentinel-old-refresh","scopes":["user:profile"],"custom":{"keep":42}}}"#;
        std::fs::write(&path, bytes).unwrap();
        let mut credentials = discover_at(path.clone(), &mut Vec::new()).unwrap();
        credentials
            .apply_refresh(
                &json!({"access_token":"sentinel-new-access","refresh_token":"sentinel-new-refresh","expires_in":3600}),
                true,
            )
            .unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["other"], json!({"keep":true}));
        assert_eq!(saved["claudeAiOauth"]["custom"], json!({"keep":42}));
        assert_eq!(saved["claudeAiOauth"]["scopes"], json!(["user:profile"]));
        assert_eq!(saved["claudeAiOauth"]["accessToken"], "sentinel-new-access");
        assert_eq!(
            saved["claudeAiOauth"]["refreshToken"],
            "sentinel-new-refresh"
        );
        assert!(saved["claudeAiOauth"]["expiresAt"].as_i64().unwrap() > 0);
        assert!(!credentials.near_expiry());
    }

    #[test]
    fn captured_usage_and_missing_meter() {
        let v: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/claude.json")).unwrap();
        let usage = Claude.parse(&v).unwrap();
        assert_eq!(usage.meters.len(), 2);
        assert_eq!(usage.meters[0].label, "Weekly");
        assert_eq!(usage.meters[0].used_percent, 4.0);
        assert!(usage.meters[0].resets_at.is_some());
        assert_eq!(usage.meters[1].label, "5h");
        assert_eq!(usage.meters[1].used_percent, 18.0);
        assert!(
            Claude
                .parse(&json!({"five_hour":{"utilization":null}}))
                .is_err()
        );
    }

    #[test]
    fn seven_day_cowork_is_parsed_as_cowork_weekly() {
        let usage = Claude
            .parse(&json!({
                "seven_day_cowork": {
                    "utilization": 33.5,
                    "resets_at": "2026-10-01T00:00:00Z"
                }
            }))
            .unwrap();
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].label, "Cowork weekly");
        assert_eq!(usage.meters[0].used_percent, 33.5);
        assert!(usage.meters[0].resets_at.is_some());
    }

    #[test]
    fn limits_only_response_parses_active_inactive_scoped_and_explicit_percent100() {
        let usage = Claude
            .parse(&json!({
                "limits": [
                    {
                        "kind": "five_hour",
                        "percent": 18,
                        "resets_at": "2026-10-01T00:00:00Z",
                        "is_active": true
                    },
                    {
                        "kind": "seven_day",
                        "percent": 4,
                        "resets_at": "2026-10-07T00:00:00Z",
                        "is_active": false
                    },
                    {
                        "kind": "seven_day",
                        "scope": {"model": {"display_name": "Haiku 4.5"}},
                        "percent": 1,
                        "is_active": false
                    },
                    {
                        "kind": "seven_day",
                        "scope": {"model": {"id": "claude-sonnet-4-5"}},
                        "utilization": 0.5
                    },
                    {
                        "kind": "seven_day",
                        "scope": {"surface": "cowork"},
                        "percent": 12
                    },
                    {
                        "name": "Daily burst",
                        "percent": 0
                    }
                ]
            }))
            .unwrap();

        let summary = usage
            .meters
            .iter()
            .map(|meter| {
                (
                    meter.label.as_str(),
                    meter.used_percent,
                    meter.resets_at.is_some(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            vec![
                ("Weekly", 4.0, true),
                ("5h", 18.0, true),
                ("Haiku 4.5 weekly", 1.0, false),
                ("claude-sonnet-4-5 weekly", 0.5, false),
                ("Cowork weekly", 12.0, false),
                ("Daily burst", 0.0, false),
            ]
        );
    }

    #[test]
    fn limits_deduplicates_against_top_level_and_earlier_entries_and_ignores_non_quota() {
        let usage = Claude
            .parse(&json!({
                "five_hour": {"utilization": 18.0, "resets_at": "2026-10-01T00:00:00Z"},
                "seven_day": {"utilization": 4.0, "resets_at": "2026-10-07T00:00:00Z"},
                "seven_day_cowork": {"utilization": 22.0, "resets_at": "2026-10-07T00:00:00Z"},
                "nimbus_quill": {"utilization": 0.0, "resets_at": null},
                "extra_usage": {"is_enabled": true, "utilization": 90.0},
                "spend": {"percent": 50, "enabled": true},
                "limits": [
                    {"kind": "session", "percent": 99, "is_active": true},
                    {"kind": "weekly", "percent": 88, "is_active": false},
                    {"kind": "seven_day", "scope": {"display_name": "Cowork"}, "percent": 77},
                    {"kind": "seven_day", "scope": {"model": {"display_name": "Sonnet 4.5"}}, "percent": null},
                    {"kind": "seven_day", "scope": {"model": {"display_name": "Sonnet 4.5"}}, "percent": 15},
                    {"kind": "weekly", "scope": {"model": {"display_name": "sonnet 4.5"}}, "percent": 55},
                    {"kind": "extra_usage", "percent": 40},
                    {"kind": "spend", "percent": 50}
                ]
            }))
            .unwrap();

        let summary = usage
            .meters
            .iter()
            .map(|meter| (meter.label.as_str(), meter.used_percent))
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            vec![
                ("Weekly", 4.0),
                ("5h", 18.0),
                ("Cowork weekly", 22.0),
                ("Sonnet 4.5 weekly", 15.0),
            ]
        );
    }

    #[test]
    fn weekly_breakdown_lists_used_products_as_a_share_of_the_weekly_limit() {
        let mut payload = json!({
            "seven_day": {"utilization": 18.0},
            "seven_day_breakdown": {"rows": [
                {"key": "claude_code", "display_name": "Claude Code", "percent": 83, "percent_of_limit": 15},
                {"key": "chat", "display_name": "Chats", "percent": 17, "percent_of_limit": 3},
                {"key": "cowork", "display_name": "Cowork", "percent": 0, "percent_of_limit": 0},
                {"key": "other", "display_name": "Other", "percent": 5},
                {"key": "new", "display_name": " ", "percent_of_limit": 4}
            ]}
        });
        let usage = Claude.parse(&payload).unwrap();
        assert_eq!(usage.meters.len(), 1, "attribution is not a quota window");
        assert_eq!(usage.breakdown_window.as_deref(), Some("Weekly"));
        assert_eq!(
            usage
                .usage_breakdown
                .iter()
                .map(|product| (product.label.as_str(), product.used_percent))
                .collect::<Vec<_>>(),
            vec![("Claude Code", 15.0), ("Chats", 3.0)]
        );

        // Without the weekly window there is nothing to attribute.
        payload["five_hour"] = payload["seven_day"].take();
        let usage = Claude.parse(&payload).unwrap();
        assert!(usage.usage_breakdown.is_empty() && usage.breakdown_window.is_none());
    }

    #[test]
    fn limits_skips_invalid_percentages_and_redacted_or_blank_labels() {
        let payload = json!({
            "limits": [
                {"kind": "five_hour"},
                {"kind": "five_hour", "percent": null},
                {"kind": "five_hour", "percent": -1},
                {"kind": "five_hour", "percent": 100.1},
                {"kind": "five_hour", "percent": "invalid"},
                {"kind": "<redacted>", "group": "<redacted>", "percent": 18, "is_active": true},
                {
                    "kind": " <REDACTED> ",
                    "scope": {"model": {"id": null}, "surface": null},
                    "percent": 3,
                    "is_active": false
                },
                {
                    "kind": "   ",
                    "name": "",
                    "scope": {"display_name": "<redacted>"},
                    "percent": 10
                },
                {"kind": "___", "scope": "___", "percent": 10},
                null
            ]
        });
        assert!(Claude.parse(&payload).is_err());

        // When a valid entry accompanies invalid/redacted ones, only the valid entry is emitted.
        let mixed = json!({
            "limits": [
                {"kind": "five_hour", "percent": null},
                {"kind": "five_hour", "percent": -5, "utilization": 20},
                {"kind": "<redacted>", "percent": 50},
                {"kind": "five_hour", "percent": 25}
            ]
        });
        let usage = Claude.parse(&mixed).unwrap();
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].label, "5h");
        assert_eq!(usage.meters[0].used_percent, 25.0);
    }

    #[test]
    fn limits_handles_scope_fallbacks_unknown_kinds_and_combined_keys() {
        let usage = Claude
            .parse(&json!({
                "seven_day_cowork": null,
                "seven_day_oauth_apps": {"utilization": 10.0},
                "limits": [
                    {"kind": "seven_day_cowork", "percent": null, "utilization": 30},
                    {"kind": "seven_day", "scope": {"surface": "oauth_apps"}, "percent": 90},
                    {
                        "kind": "seven_day",
                        "scope": {"model": {"display_name": "<redacted>", "id": "claude-opus-4"}},
                        "percent": 100
                    },
                    {"kind": "five_hour", "scope": "Opus", "percent": 7},
                    {"kind": "monthly_tokens", "percent": 42},
                    {
                        "name": "Sonnet 4.5 daily",
                        "scope": {"model": {"display_name": "Sonnet 4.5"}},
                        "percent": 11
                    }
                ]
            }))
            .unwrap();

        let summary = usage
            .meters
            .iter()
            .map(|meter| (meter.label.as_str(), meter.used_percent))
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            vec![
                ("OAuth apps weekly", 10.0),
                ("Cowork weekly", 30.0),
                ("claude-opus-4 weekly", 100.0),
                ("Opus 5h", 7.0),
                ("Monthly tokens", 42.0),
                ("Sonnet 4.5 daily", 11.0),
            ]
        );
    }

    #[test]
    fn profile_plan_prefers_display_name_then_organization_type() {
        assert_eq!(
            plan_from_profile(&json!({
                "organization": {
                    "organization_type": "claude_max",
                    "plan_display_name": "Ultra",
                }
            }))
            .as_deref(),
            Some("Ultra")
        );
        assert_eq!(
            plan_from_profile(&json!({
                "organization": {"organization_type": "claude_max"}
            }))
            .as_deref(),
            Some("max")
        );
        assert_eq!(plan_from_profile(&json!({"organization": {}})), None);
        assert_eq!(plan_from_profile(&json!({})), None);
    }

    const CLAUDE_USAGE_JSON: &str =
        r#"{"five_hour":{"utilization":25,"resets_at":"2026-10-01T00:00:00Z"}}"#;
    const CLAUDE_PROFILE_JSON: &str = r#"{"organization":{"plan_display_name":"Max"}}"#;
    const CLAUDE_REFRESH_JSON: &str = r#"{"access_token":"synthetic-new-access","refresh_token":"synthetic-new-refresh","expires_in":3600}"#;

    async fn run_claude_local_fetch(
        client: &Client,
        credentials: &mut Credentials,
        usage_replies: Vec<crate::providers::test_http::ScriptedReply>,
        profile_replies: Vec<crate::providers::test_http::ScriptedReply>,
        refresh_replies: Vec<crate::providers::test_http::ScriptedReply>,
    ) -> (Result<Value>, Vec<String>, Vec<String>, Vec<String>) {
        use crate::providers::test_http::MockServer;
        let usage_srv = MockServer::spawn("/api/oauth/usage", usage_replies);
        let profile_srv = MockServer::spawn("/api/oauth/profile", profile_replies);
        let refresh_srv = MockServer::spawn("/v1/oauth/token", refresh_replies);
        let result = fetch_at(
            client,
            credentials,
            usage_srv.url(),
            profile_srv.url(),
            None,
            refresh_srv.url(),
            true,
        )
        .await;
        (
            result,
            usage_srv.finish(),
            profile_srv.finish(),
            refresh_srv.finish(),
        )
    }

    #[tokio::test]
    async fn reactive_refresh_on_401_rotates_disk_and_retries_usage_and_live_plan() {
        use crate::providers::test_http::{ScriptedReply, local_client};
        let client = local_client();
        let future_ms = (time::OffsetDateTime::now_utc().unix_timestamp() + 3600) * 1000;

        // Test both non-expiring `expiresAt` and absent expiry field.
        for oauth_entry in [
            json!({
                "accessToken": "synthetic-old-access",
                "refreshToken": "synthetic-old-refresh",
                "expiresAt": future_ms,
                "scopes": ["user:profile", "user:inference"],
                "custom": {"keep": 7}
            }),
            json!({
                "accessToken": "synthetic-old-access",
                "refreshToken": "synthetic-old-refresh",
                "scopes": ["user:profile", "user:inference"],
                "custom": {"keep": 7}
            }),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("credentials.json");
            std::fs::write(
                &path,
                json!({"other": {"keep": 42}, "claudeAiOauth": oauth_entry}).to_string(),
            )
            .unwrap();
            let mut credentials = discover_at(path.clone(), &mut Vec::new()).unwrap();

            let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
                &client,
                &mut credentials,
                vec![
                    ScriptedReply::status(401, r#"{"error":"revoked"}"#),
                    ScriptedReply::ok(CLAUDE_USAGE_JSON),
                ],
                vec![ScriptedReply::ok(CLAUDE_PROFILE_JSON)],
                vec![ScriptedReply::ok(CLAUDE_REFRESH_JSON)],
            )
            .await;
            let payload = result.expect("reactive refresh on 401 should rotate and succeed");

            assert_eq!(usage_reqs.len(), 2);
            assert!(
                usage_reqs[0]
                    .to_ascii_lowercase()
                    .contains("authorization: bearer synthetic-old-access")
            );
            assert!(
                usage_reqs[1]
                    .to_ascii_lowercase()
                    .contains("authorization: bearer synthetic-new-access")
            );
            assert_eq!(refresh_reqs.len(), 1);
            assert!(refresh_reqs[0].contains(r#""grant_type":"refresh_token""#));
            assert!(refresh_reqs[0].contains(r#""refresh_token":"synthetic-old-refresh""#));
            assert_eq!(profile_reqs.len(), 1);
            assert!(
                profile_reqs[0]
                    .to_ascii_lowercase()
                    .contains("authorization: bearer synthetic-new-access"),
                "live_plan must use rotated token: {}",
                profile_reqs[0]
            );

            let usage = Claude.parse(&payload).unwrap();
            assert_eq!(usage.meters.len(), 1);
            assert_eq!(usage.meters[0].used_percent, 25.0);
            assert_eq!(usage.plan.as_deref(), Some("Max"));

            let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["other"], json!({"keep": 42}));
            assert_eq!(saved["claudeAiOauth"]["custom"], json!({"keep": 7}));
            assert_eq!(
                saved["claudeAiOauth"]["accessToken"],
                "synthetic-new-access"
            );
            assert_eq!(
                saved["claudeAiOauth"]["refreshToken"],
                "synthetic-new-refresh"
            );
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn reactive_refresh_stops_without_looping_on_second_401_and_after_proactive_refresh() {
        use crate::providers::test_http::{ScriptedReply, local_client};
        let client = local_client();
        let now_ms = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;

        // 1) Reactive refresh succeeds, then retried usage also returns 401 -> no loop.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(
            &path,
            json!({"claudeAiOauth": {
                "accessToken": "synthetic-old-access",
                "refreshToken": "synthetic-old-refresh",
                "expiresAt": now_ms + 3_600_000
            }})
            .to_string(),
        )
        .unwrap();
        let mut credentials = discover_at(path.clone(), &mut Vec::new()).unwrap();
        let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
            &client,
            &mut credentials,
            vec![
                ScriptedReply::status(401, r#"{"error":"secret-body-401"}"#),
                ScriptedReply::status(401, r#"{"error":"secret-body-retry"}"#),
            ],
            vec![],
            vec![ScriptedReply::ok(CLAUDE_REFRESH_JSON)],
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.status, Status::Reconnect);
        assert!(!err.message.contains("synthetic-old-access"));
        assert!(!err.message.contains("synthetic-new-access"));
        assert!(!err.message.contains("secret-body"));
        assert_eq!(usage_reqs.len(), 2);
        assert_eq!(refresh_reqs.len(), 1);
        assert_eq!(profile_reqs.len(), 0);
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved["claudeAiOauth"]["accessToken"],
            "synthetic-new-access"
        );

        // 2) Proactive refresh ran (near_expiry == true), then usage returns 401 -> no 2nd refresh.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(
            &path,
            json!({"claudeAiOauth": {
                "accessToken": "synthetic-old-access",
                "refreshToken": "synthetic-old-refresh",
                "expiresAt": now_ms + 30_000
            }})
            .to_string(),
        )
        .unwrap();
        let mut credentials = discover_at(path, &mut Vec::new()).unwrap();
        let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
            &client,
            &mut credentials,
            vec![ScriptedReply::status(401, r#"{"error":"still-401"}"#)],
            vec![],
            vec![ScriptedReply::ok(CLAUDE_REFRESH_JSON)],
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.status, Status::Reconnect);
        assert_eq!(usage_reqs.len(), 1);
        assert!(
            usage_reqs[0]
                .to_ascii_lowercase()
                .contains("authorization: bearer synthetic-new-access")
        );
        assert_eq!(refresh_reqs.len(), 1);
        assert_eq!(profile_reqs.len(), 0);
    }

    #[tokio::test]
    async fn terminal_reconnect_rate_limit_backoff_and_concurrent_cli_edit() {
        use crate::providers::test_http::{ScriptedReply, local_client};
        let client = local_client();
        let future_ms = (time::OffsetDateTime::now_utc().unix_timestamp() + 3600) * 1000;

        // Missing refreshToken -> terminal Reconnect, 0 refresh calls.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(
            &path,
            json!({"claudeAiOauth": {"accessToken": "synthetic-old-access", "expiresAt": future_ms}})
                .to_string(),
        )
        .unwrap();
        let mut credentials = discover_at(path, &mut Vec::new()).unwrap();
        let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
            &client,
            &mut credentials,
            vec![ScriptedReply::status(401, r#"{"error":"revoked"}"#)],
            vec![],
            vec![],
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.status, Status::Reconnect);
        assert!(err.message.contains("HTTP 401"));
        assert_eq!(usage_reqs.len(), 1);
        assert_eq!(refresh_reqs.len(), 0);
        assert_eq!(profile_reqs.len(), 0);

        // Blank accessToken with !near_expiry() and present refreshToken fails before HTTP.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(
            &path,
            json!({"claudeAiOauth": {
                "accessToken": "   ",
                "refreshToken": "synthetic-old-refresh",
                "expiresAt": future_ms
            }})
            .to_string(),
        )
        .unwrap();
        let mut credentials = discover_at(path, &mut Vec::new()).unwrap();
        let (result, usage_reqs, profile_reqs, refresh_reqs) =
            run_claude_local_fetch(&client, &mut credentials, vec![], vec![], vec![]).await;
        assert_eq!(result.unwrap_err().status, Status::Reconnect);
        assert_eq!(usage_reqs.len(), 0);
        assert_eq!(refresh_reqs.len(), 0);
        assert_eq!(profile_reqs.len(), 0);

        // Refresh returns 400/401/403 -> terminal Reconnect, disk untouched, no secrets.
        for status in [400u16, 401, 403] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("credentials.json");
            let original = json!({"claudeAiOauth": {
                "accessToken": "synthetic-old-access",
                "refreshToken": "synthetic-old-refresh",
                "expiresAt": future_ms
            }})
            .to_string();
            std::fs::write(&path, &original).unwrap();
            let mut credentials = discover_at(path.clone(), &mut Vec::new()).unwrap();
            let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
                &client,
                &mut credentials,
                vec![ScriptedReply::status(401, r#"{"error":"revoked"}"#)],
                vec![],
                vec![ScriptedReply::status(
                    status,
                    r#"{"error":"invalid_grant","secret":"synthetic-leak"}"#,
                )],
            )
            .await;
            let err = result.unwrap_err();
            assert_eq!(err.status, Status::Reconnect, "status {status}");
            assert!(!err.message.contains("synthetic-old-refresh"));
            assert!(!err.message.contains("synthetic-leak"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            assert_eq!(usage_reqs.len(), 1);
            assert_eq!(refresh_reqs.len(), 1);
            assert_eq!(profile_reqs.len(), 0);
        }

        // Usage 429 preserves Retry-After and triggers 0 refresh calls.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(
            &path,
            json!({"claudeAiOauth": {
                "accessToken": "synthetic-old-access",
                "refreshToken": "synthetic-old-refresh",
                "expiresAt": future_ms
            }})
            .to_string(),
        )
        .unwrap();
        let mut credentials = discover_at(path.clone(), &mut Vec::new()).unwrap();
        let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
            &client,
            &mut credentials,
            vec![ScriptedReply::rate_limit("45")],
            vec![],
            vec![],
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.status, Status::Error);
        assert_eq!(err.retry_after_secs, Some(45));
        assert_eq!(usage_reqs.len(), 1);
        assert_eq!(refresh_reqs.len(), 0);
        assert_eq!(profile_reqs.len(), 0);

        // Usage 401 -> Refresh 429 preserves Retry-After: 60.
        let mut credentials = discover_at(path.clone(), &mut Vec::new()).unwrap();
        let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
            &client,
            &mut credentials,
            vec![ScriptedReply::status(401, r#"{"error":"revoked"}"#)],
            vec![],
            vec![ScriptedReply::rate_limit("60")],
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.status, Status::Error);
        assert_eq!(err.retry_after_secs, Some(60));
        assert_eq!(usage_reqs.len(), 1);
        assert_eq!(refresh_reqs.len(), 1);
        assert_eq!(profile_reqs.len(), 0);

        // Concurrent CLI edit during reactive refresh returns Error and preserves CLI file.
        let mut credentials = discover_at(path.clone(), &mut Vec::new()).unwrap();
        let cli_updated =
            r#"{"claudeAiOauth":{"accessToken":"synthetic-cli-newer","refreshToken":"cli-r"}}"#;
        let path_for_hook = path.clone();
        let (result, usage_reqs, profile_reqs, refresh_reqs) = run_claude_local_fetch(
            &client,
            &mut credentials,
            vec![ScriptedReply::status(401, r#"{"error":"revoked"}"#)],
            vec![],
            vec![ScriptedReply::ok(CLAUDE_REFRESH_JSON).with_hook(move || {
                std::fs::write(&path_for_hook, cli_updated).unwrap();
            })],
        )
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.status, Status::Error);
        assert!(!err.message.contains("synthetic-new-access"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cli_updated);
        assert_eq!(usage_reqs.len(), 1);
        assert_eq!(refresh_reqs.len(), 1);
        assert_eq!(profile_reqs.len(), 0);
    }

    #[test]
    fn claude_canonicalizes_5h_and_deduplicates_weekly_all_and_weekly_scoped() {
        let usage = Claude
            .parse(&serde_json::json!({
                "five_hour": {"utilization": 12.0},
                "seven_day": {"utilization": 100.0},
                "limits": [
                    {"kind": "weekly_all", "percent": 100},
                    {"kind": "weekly_scoped", "scope": "Fable", "percent": 0}
                ]
            }))
            .unwrap();
        let labels: Vec<&str> = usage.meters.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["Weekly", "5h", "Fable weekly"]);
    }

    #[test]
    fn claude_places_weekly_before_5h_even_when_weekly_arrives_from_limits() {
        let usage = Claude
            .parse(&serde_json::json!({
                "five_hour": {"utilization": 92.0},
                "limits": [
                    {"kind": "five_hour_scoped", "scope": "Opus", "percent": 30},
                    {"kind": "weekly_all", "percent": 12},
                    {"kind": "weekly_scoped", "scope": "Sonnet", "percent": 40}
                ]
            }))
            .unwrap();
        let labels: Vec<&str> = usage.meters.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["Weekly", "5h", "Opus 5h", "Sonnet weekly"]);
    }

    #[test]
    fn claude_canonicalizes_all_and_scoped_5h_and_sanitizes_fallback_labels() {
        let usage = Claude
            .parse(&serde_json::json!({
                "limits": [
                    {"kind": "five_hour_all", "percent": 10},
                    {"kind": "session_all", "percent": 20},
                    {"kind": "five_hour_scoped", "scope": "Opus", "percent": 30},
                    {"kind": "session_scoped", "scope": "Sonnet", "percent": 40},
                    {"kind": "weekly_scoped", "percent": 50},
                    {"kind": "weekly_all", "scope": "Haiku", "percent": 60},
                    {"name": "Burst Limit Remaining", "percent": 70},
                    {"name": "Limit Remaining", "percent": 80}
                ]
            }))
            .unwrap();
        let labels: Vec<&str> = usage.meters.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Weekly",
                "5h",
                "Opus 5h",
                "Sonnet 5h",
                "Haiku weekly",
                "Burst",
            ]
        );
    }

    #[test]
    fn extra_usage_spend_and_prepaid_stay_out_of_meters_and_hide_when_empty() {
        let captured: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/claude.json")).unwrap();
        let captured_usage = Claude.parse(&captured).unwrap();
        assert_eq!(captured_usage.extra_credit, None);

        // Disabled extra usage with a remembered limit and zero spend stays hidden.
        let disabled = Claude
            .parse(&json!({
                "seven_day": {"utilization": 89.0},
                "extra_usage": {"is_enabled": false, "monthly_limit": 20000, "used_credits": 0},
                "spend": {
                    "enabled": false,
                    "used": {"amount_minor": 0, "currency": "USD", "exponent": 2},
                    "limit": {"amount_minor": 20000, "currency": "USD", "exponent": 2},
                    "balance": null
                },
                "_prepaid": {
                    "amount": 0,
                    "currency": "EUR",
                    "balance": {"money": {"amount_minor": 0, "currency": "EUR", "exponent": 2}}
                }
            }))
            .unwrap();
        assert_eq!(disabled.meters.len(), 1);
        assert_eq!(disabled.meters[0].used_percent, 89.0);
        assert_eq!(disabled.extra_credit, None);

        // Enabled structured `spend` with used + limit produces a full bar.
        let spend_cap = Claude
            .parse(&json!({
                "five_hour": {"utilization": 100.0},
                "spend": {
                    "enabled": true,
                    "used": {"amount_minor": 14375, "currency": "USD", "exponent": 2},
                    "limit": {"amount_minor": 20000, "currency": "USD", "exponent": 2},
                    "balance": null
                }
            }))
            .unwrap();
        assert_eq!(spend_cap.meters.len(), 1);
        assert_eq!(spend_cap.meters[0].used_percent, 100.0);
        let credit = spend_cap.extra_credit.unwrap();
        assert_eq!(credit.left_cents, Some(5625));
        assert_eq!(credit.spent_this_month_cents, Some(14375));
        assert_eq!(credit.total_cents(), Some(20000));
        assert_eq!(
            credit.amounts_label(),
            "$56.25 left · $143.75 spent this month"
        );

        // Overspend past the monthly cap clamps remaining at $0.00 instead of underflowing.
        let overspend = Claude
            .parse(&json!({
                "five_hour": {"utilization": 100.0},
                "spend": {
                    "enabled": true,
                    "used": {"amount_minor": 20500, "currency": "USD", "exponent": 2},
                    "limit": {"amount_minor": 20000, "currency": "USD", "exponent": 2}
                }
            }))
            .unwrap();
        let credit = overspend.extra_credit.unwrap();
        assert_eq!(credit.left_cents, Some(0));
        assert_eq!(credit.spent_this_month_cents, Some(20500));
        assert_eq!(credit.used_percent(), Some(100.0));

        // Legacy/minimal `extra_usage` without `spend` parses minor units and currency.
        let legacy = Claude
            .parse(&json!({
                "seven_day": {"utilization": 50.0},
                "extra_usage": {
                    "is_enabled": true,
                    "monthly_limit": 5000,
                    "used_credits": 1250.0,
                    "currency": "EUR",
                    "decimal_places": 2
                }
            }))
            .unwrap();
        let credit = legacy.extra_credit.unwrap();
        assert_eq!(credit.left_cents, Some(3750));
        assert_eq!(credit.spent_this_month_cents, Some(1250));
        assert_eq!(
            credit.amounts_label(),
            "€37.50 left · €12.50 spent this month"
        );

        // Uncapped monthly spend shows spent-this-month text only.
        let uncapped = Claude
            .parse(&json!({
                "seven_day": {"utilization": 50.0},
                "spend": {
                    "enabled": true,
                    "used": {"amount_minor": 1250, "currency": "USD", "exponent": 2},
                    "limit": null,
                    "balance": null
                }
            }))
            .unwrap();
        let credit = uncapped.extra_credit.unwrap();
        assert_eq!(credit.left_cents, None);
        assert_eq!(credit.spent_this_month_cents, Some(1250));
        assert_eq!(credit.used_percent(), None);
        assert_eq!(credit.amounts_label(), "$12.50 spent this month");

        // Prepaid EUR balance never mixes with a $0 USD spend field.
        let prepaid_eur = Claude
            .parse(&json!({
                "seven_day": {"utilization": 89.0},
                "spend": {
                    "enabled": false,
                    "used": {"amount_minor": 0, "currency": "USD", "exponent": 2},
                    "limit": null,
                    "balance": null
                },
                "_prepaid": {
                    "amount": 2000,
                    "currency": "EUR",
                    "balance": {"money": {"amount_minor": 2000, "currency": "EUR", "exponent": 2}}
                }
            }))
            .unwrap();
        let credit = prepaid_eur.extra_credit.unwrap();
        assert_eq!(credit.left_cents, Some(2000));
        assert_eq!(credit.spent_this_month_cents, None);
        assert_eq!(credit.amounts_label(), "€20.00 left");

        // Same-currency prepaid balance + spent yields a combined bar.
        let prepaid_same = Claude
            .parse(&json!({
                "seven_day": {"utilization": 89.0},
                "spend": {
                    "enabled": true,
                    "used": {"amount_minor": 500, "currency": "EUR", "exponent": 2},
                    "limit": null,
                    "balance": null
                },
                "_prepaid": {
                    "amount": 2500,
                    "currency": "EUR",
                    "balance": {"money": {"amount_minor": 2500, "currency": "EUR", "exponent": 2}}
                }
            }))
            .unwrap();
        let credit = prepaid_same.extra_credit.unwrap();
        assert_eq!(credit.left_cents, Some(2500));
        assert_eq!(credit.spent_this_month_cents, Some(500));
        assert_eq!(credit.total_cents(), Some(3000));
        assert_eq!(
            credit.amounts_label(),
            "€25.00 left · €5.00 spent this month"
        );
    }

    #[tokio::test]
    async fn fetch_reads_optional_prepaid_credits_and_fails_soft() {
        use crate::providers::test_http::{MockServer, ScriptedReply, local_client};
        let client = local_client();
        let future_ms = (time::OffsetDateTime::now_utc().unix_timestamp() + 3600) * 1000;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(
            &path,
            json!({"claudeAiOauth": {
                "accessToken": "synthetic-access",
                "expiresAt": future_ms
            }})
            .to_string(),
        )
        .unwrap();
        let mut credentials = discover_at(path, &mut Vec::new()).unwrap();

        let usage_srv = MockServer::spawn(
            "/api/oauth/usage",
            vec![ScriptedReply::ok(CLAUDE_USAGE_JSON)],
        );
        let profile_srv = MockServer::spawn(
            "/api/oauth/profile",
            vec![ScriptedReply::ok(
                r#"{"organization":{"uuid":"org-1234","plan_display_name":"Ultra"}}"#,
            )],
        );
        let prepaid_srv = MockServer::spawn(
            "/api/oauth/organizations/org-1234/prepaid/credits",
            vec![ScriptedReply::ok(
                r#"{"amount":1500,"currency":"EUR","balance":{"money":{"amount_minor":1500,"currency":"EUR","exponent":2}}}"#,
            )],
        );
        let prepaid_origin = prepaid_srv
            .url()
            .strip_suffix("/api/oauth/organizations/org-1234/prepaid/credits")
            .unwrap();
        let payload = fetch_at(
            &client,
            &mut credentials,
            usage_srv.url(),
            profile_srv.url(),
            Some(prepaid_origin),
            "http://127.0.0.1:1/unused",
            true,
        )
        .await
        .unwrap();
        let prepaid_reqs = prepaid_srv.finish();
        let _ = usage_srv.finish();
        let _ = profile_srv.finish();

        assert_eq!(prepaid_reqs.len(), 1);
        assert!(
            prepaid_reqs[0].starts_with("GET /api/oauth/organizations/org-1234/prepaid/credits ")
        );
        let usage = Claude.parse(&payload).unwrap();
        assert_eq!(usage.plan.as_deref(), Some("Ultra"));
        assert_eq!(usage.extra_credit.unwrap().amounts_label(), "€15.00 left");

        // Failing prepaid endpoint degrades cleanly without failing usage.
        let usage_srv = MockServer::spawn(
            "/api/oauth/usage",
            vec![ScriptedReply::ok(CLAUDE_USAGE_JSON)],
        );
        let profile_srv = MockServer::spawn(
            "/api/oauth/profile",
            vec![ScriptedReply::ok(
                r#"{"organization":{"uuid":"org-1234","plan_display_name":"Ultra"}}"#,
            )],
        );
        let prepaid_srv = MockServer::spawn(
            "/api/oauth/organizations/org-1234/prepaid/credits",
            vec![ScriptedReply::status(403, r#"{"error":"forbidden"}"#)],
        );
        let prepaid_origin = prepaid_srv
            .url()
            .strip_suffix("/api/oauth/organizations/org-1234/prepaid/credits")
            .unwrap();
        let payload = fetch_at(
            &client,
            &mut credentials,
            usage_srv.url(),
            profile_srv.url(),
            Some(prepaid_origin),
            "http://127.0.0.1:1/unused",
            true,
        )
        .await
        .unwrap();
        let _ = prepaid_srv.finish();
        let _ = usage_srv.finish();
        let _ = profile_srv.finish();

        let usage = Claude.parse(&payload).unwrap();
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.extra_credit, None);
    }
}
