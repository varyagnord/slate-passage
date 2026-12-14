//! Pure integer-kopeck domain rules for «Биржа Мир OpenCart» (escrow, fees, anti-bypass,
//! OCMOD release gate, B2C CloudPayments + 54-FZ vs B2B Elba + Nominal settlement).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeeTier {
    Standard,
    Pro,
    FriendlyRepeat,
}

impl FeeTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Pro => "pro",
            Self::FriendlyRepeat => "friendly_repeat",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettlementChannel {
    B2cCloudpayments54Fz,
    B2bElbaNominalEdo,
}

impl SettlementChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::B2cCloudpayments54Fz => "b2c_cloudpayments_54fz",
            Self::B2bElbaNominalEdo => "b2b_elba_nominal_edo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcmodGateStatus {
    NotUploaded,
    Clean,
    Warning,
    CriticalBlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneStatus {
    Pending,
    InProgress,
    Submitted,
    Accepted,
    Disputed,
    Refunded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeFeePolicy {
    pub fee_standard_bps: i64,
    pub fee_pro_bps: i64,
    pub fee_friendly_bps: i64,
    pub b2b_surcharge_bps: i64,
}

impl Default for ExchangeFeePolicy {
    fn default() -> Self {
        Self {
            fee_standard_bps: 1200,
            fee_pro_bps: 800,
            fee_friendly_bps: 400,
            b2b_surcharge_bps: 200,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeEconomics {
    pub gross_kopecks: i64,
    pub base_fee_bps: i64,
    pub b2b_surcharge_bps: i64,
    pub total_fee_bps: i64,
    pub platform_fee_kopecks: i64,
    pub executor_net_kopecks: i64,
}

pub fn calculate_exchange_economics(
    gross_kopecks: i64,
    tier: FeeTier,
    channel: SettlementChannel,
    policy: ExchangeFeePolicy,
) -> Option<ExchangeEconomics> {
    if gross_kopecks <= 0 {
        return None;
    }
    let base_fee_bps = match tier {
        FeeTier::FriendlyRepeat => policy.fee_friendly_bps,
        FeeTier::Pro => policy.fee_pro_bps,
        FeeTier::Standard => policy.fee_standard_bps,
    }
    .clamp(0, 4000);

    let b2b_surcharge_bps = if channel == SettlementChannel::B2bElbaNominalEdo {
        policy.b2b_surcharge_bps.clamp(0, 1000)
    } else {
        0
    };

    let total_fee_bps = (base_fee_bps + b2b_surcharge_bps).clamp(0, 5000);
    let fee_i128 = (i128::from(gross_kopecks) * i128::from(total_fee_bps) + 5_000) / 10_000;
    let platform_fee_kopecks = i64::try_from(fee_i128).ok()?;
    let executor_net_kopecks = gross_kopecks.checked_sub(platform_fee_kopecks)?;
    if platform_fee_kopecks < 0 || executor_net_kopecks < 0 {
        return None;
    }

    Some(ExchangeEconomics {
        gross_kopecks,
        base_fee_bps,
        b2b_surcharge_bps,
        total_fee_bps,
        platform_fee_kopecks,
        executor_net_kopecks,
    })
}

pub fn can_submit_bid(buyer_id: uuid::Uuid, executor_id: uuid::Uuid, price_kopecks: i64, days: i32) -> bool {
    buyer_id != executor_id && price_kopecks > 0 && (1..=180).contains(&days)
}

/// Detects direct off-platform contact leaks (Telegram handles, phones, WhatsApp, emails, URLs)
/// so bids stay inside safe escrow before acceptance.
pub fn detect_contact_leak(text: &str) -> Vec<&'static str> {
    let lower = text.to_ascii_lowercase();
    let mut flags = Vec::new();

    if lower.contains("t.me/") || lower.contains("telegram.me/") || contains_handle_token(&lower) {
        flags.push("telegram_handle");
    }
    if lower.contains("wa.me/") || lower.contains("whatsapp") || lower.contains("viber") {
        flags.push("external_messenger");
    }
    if contains_email_like(&lower) {
        flags.push("email");
    }
    if contains_phone_like(&lower) {
        flags.push("phone_number");
    }
    if lower.contains("sberbank") || lower.contains("на карту") || lower.contains("переводом на карту") {
        flags.push("direct_card_transfer");
    }

    flags
}

fn contains_handle_token(lower: &str) -> bool {
    lower
        .split_whitespace()
        .any(|tok| tok.starts_with('@') && tok.len() >= 4 && !tok.contains('.'))
}

fn contains_email_like(lower: &str) -> bool {
    lower.split_whitespace().any(|tok| {
        let Some((_, domain)) = tok.split_once('@') else {
            return false;
        };
        domain.contains('.') && domain.len() >= 4
    })
}

fn contains_phone_like(lower: &str) -> bool {
    let mut consecutive_digits = 0usize;
    for ch in lower.chars() {
        if ch.is_ascii_digit() {
            consecutive_digits += 1;
            if consecutive_digits >= 10 {
                return true;
            }
        } else if !matches!(ch, ' ' | '-' | '(' | ')' | '+') {
            consecutive_digits = 0;
        }
    }
    false
}

pub fn can_accept_milestone(
    from: MilestoneStatus,
    require_ocmod_scan: bool,
    scan_status: OcmodGateStatus,
) -> Result<(), &'static str> {
    if !matches!(from, MilestoneStatus::Submitted | MilestoneStatus::InProgress) {
        return Err("Принять этап можно только после сдачи результата исполнителем");
    }
    if require_ocmod_scan && scan_status == OcmodGateStatus::CriticalBlocked {
        return Err("Приёмка заблокирована: автосканер OCMOD/ZIP нашёл критическую угрозу");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisputeSplit {
    pub buyer_refund_kopecks: i64,
    pub executor_gross_kopecks: i64,
    pub platform_fee_kopecks: i64,
    pub executor_net_kopecks: i64,
}

pub fn calculate_dispute_split(
    gross_kopecks: i64,
    total_fee_bps: i64,
    buyer_refund_percent: i64,
) -> Option<DisputeSplit> {
    if gross_kopecks <= 0 || !(0..=100).contains(&buyer_refund_percent) {
        return None;
    }
    let refund_i128 = (i128::from(gross_kopecks) * i128::from(buyer_refund_percent) + 50) / 100;
    let buyer_refund_kopecks = i64::try_from(refund_i128).ok()?;
    let executor_gross_kopecks = gross_kopecks.checked_sub(buyer_refund_kopecks)?;
    let fee_bps = total_fee_bps.clamp(0, 5000);
    let fee_i128 = (i128::from(executor_gross_kopecks) * i128::from(fee_bps) + 5_000) / 10_000;
    let platform_fee_kopecks = i64::try_from(fee_i128).ok()?;
    let executor_net_kopecks = executor_gross_kopecks.checked_sub(platform_fee_kopecks)?;

    Some(DisputeSplit {
        buyer_refund_kopecks,
        executor_gross_kopecks,
        platform_fee_kopecks,
        executor_net_kopecks,
    })
}

pub fn npd_payout_allowed(
    seller_legal_type: &str,
    npd_status: &str,
    require_npd_check: bool,
) -> Result<(), &'static str> {
    if !require_npd_check || seller_legal_type != "self_employed_npd" {
        return Ok(());
    }
    match npd_status {
        "npd_active" => Ok(()),
        "npd_inactive_blocked" => {
            Err("Выплата заморожена по 422-ФЗ: статус самозанятого в ФНС НПД неактивен")
        }
        _ => Err("Требуется актуальная проверка ИНН в ФНС НПД перед выплатой по этапу"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn b2c_and_b2b_economics_preserve_kopeck_invariant() {
        let policy = ExchangeFeePolicy::default();
        let b2c_std = calculate_exchange_economics(
            1_000_000,
            FeeTier::Standard,
            SettlementChannel::B2cCloudpayments54Fz,
            policy,
        )
        .unwrap();
        assert_eq!(b2c_std.total_fee_bps, 1200);
        assert_eq!(b2c_std.platform_fee_kopecks, 120_000);
        assert_eq!(b2c_std.executor_net_kopecks, 880_000);

        let b2b_pro = calculate_exchange_economics(
            1_500_000,
            FeeTier::Pro,
            SettlementChannel::B2bElbaNominalEdo,
            policy,
        )
        .unwrap();
        assert_eq!(b2b_pro.total_fee_bps, 1000); // 8% PRO + 2% B2B Elba/Nominal
        assert_eq!(b2b_pro.platform_fee_kopecks + b2b_pro.executor_net_kopecks, 1_500_000);

        let friendly = calculate_exchange_economics(
            2_500_000,
            FeeTier::FriendlyRepeat,
            SettlementChannel::B2cCloudpayments54Fz,
            policy,
        )
        .unwrap();
        assert_eq!(friendly.total_fee_bps, 400);
        assert_eq!(friendly.platform_fee_kopecks, 100_000);
    }

    #[test]
    fn anti_bypass_catches_handles_phones_and_card_transfers() {
        assert!(!detect_contact_leak("Пишите в @alex_dev обсудим дешевле").is_empty());
        assert!(!detect_contact_leak("Мой номер +7 (999) 123-45-67").is_empty());
        assert!(!detect_contact_leak("Можно оплату переводом на карту").is_empty());
        assert!(detect_contact_leak("Сделаю адаптацию ocStore 3 за 3 дня, тест на стейдже.").is_empty());
    }

    #[test]
    fn ocmod_critical_finding_blocks_milestone_acceptance() {
        let err = can_accept_milestone(
            MilestoneStatus::Submitted,
            true,
            OcmodGateStatus::CriticalBlocked,
        );
        assert!(err.is_err());
        assert!(can_accept_milestone(MilestoneStatus::Submitted, true, OcmodGateStatus::Clean).is_ok());
    }

    #[test]
    fn self_bidding_is_rejected_and_dispute_split_balances() {
        let u = Uuid::new_v4();
        assert!(!can_submit_bid(u, u, 500_000, 3));
        assert!(can_submit_bid(u, Uuid::new_v4(), 500_000, 3));

        let split = calculate_dispute_split(1_000_000, 1000, 40).unwrap();
        assert_eq!(split.buyer_refund_kopecks, 400_000);
        assert_eq!(
            split.buyer_refund_kopecks + split.platform_fee_kopecks + split.executor_net_kopecks,
            1_000_000
        );
    }
}
