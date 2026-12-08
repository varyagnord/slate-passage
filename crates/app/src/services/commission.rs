//! Типобезопасный домен динамических комиссий, проверки ИНН/БИК и раздельных
//! конечных автоматов продаж/выплат (Rust 2024).

use std::fmt;

pub const MAX_FEE_BPS: u16 = 5_000; // 50.00%
pub const MIN_INCREASE_NOTICE_DAYS: i64 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Kopecks(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FeeBps(u16);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommissionError {
    InvalidFeeBps(i16),
    NoticePeriodTooShort { required_days: i64, provided_days: i64 },
    InvalidInnChecksum,
    InvalidBankAccountChecksum,
}

impl fmt::Display for CommissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFeeBps(v) => write!(f, "ставка комиссии вне допустимого диапазона 0..=5000 bps: {v}"),
            Self::NoticePeriodTooShort { required_days, provided_days } => write!(
                f,
                "повышение комиссии требует уведомления минимум за {required_days} дн. (указано {provided_days} дн.)"
            ),
            Self::InvalidInnChecksum => write!(f, "неверная контрольная сумма ИНН (10 или 12 цифр)"),
            Self::InvalidBankAccountChecksum => write!(f, "неверный контрольный ключ БИК и расчётного счёта (ЦБ РФ)"),
        }
    }
}

impl std::error::Error for CommissionError {}

impl FeeBps {
    pub const DEFAULT_15_PCT: Self = Self(1_500);

    pub fn try_new(raw: i16) -> Result<Self, CommissionError> {
        let v = u16::try_from(raw).map_err(|_| CommissionError::InvalidFeeBps(raw))?;
        (v <= MAX_FEE_BPS)
            .then_some(Self(v))
            .ok_or(CommissionError::InvalidFeeBps(raw))
    }

    pub const fn as_u16(self) -> u16 {
        self.0
    }

    pub const fn as_i16(self) -> i16 {
        self.0 as i16
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeSeverity {
    Beneficial,
    Editorial,
    TariffIncrease,
    MajorLegalRevision,
}

/// Независимый автомат №1: состояние продаж.
/// Пауза продаж НИКОГДА не блокирует вывод уже заработанных средств.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SellingState {
    DraftOnly,
    Active,
    GracePeriod,
    PausedAwaitingConsent,
    DeclinedArchived,
    SuspendedAdmin,
}

impl SellingState {
    pub const fn allows_new_paid_orders(self) -> bool {
        matches!(self, Self::Active | Self::GracePeriod)
    }
}

/// Независимый автомат №2: состояние выплат (управляется Pre-Payout Gate ФНС НПД).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayoutState {
    NotConfigured,
    Ready,
    PausedNpdLost,
    PausedNpdCheckPending,
    FrozenLegal,
}

impl PayoutState {
    pub const fn allows_withdrawal(self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderLineSplit {
    pub gross: Kopecks,
    pub applied_fee_bps: FeeBps,
    pub platform_fee: Kopecks,
    pub referral_reward: Kopecks,
    pub platform_net: Kopecks,
    pub seller_net: Kopecks,
}

/// Расчёт сплита в `i128` без риска переполнения.
/// Инвариант: `platform_fee + seller_net == gross` для любых сумм и ставок.
pub fn split_order_line(
    gross: Kopecks,
    fee_bps: FeeBps,
    referral_bps: FeeBps,
    has_referrer: bool,
) -> OrderLineSplit {
    let g = i128::from(gross.0.max(0));
    let platform_fee = ((g * i128::from(fee_bps.as_u16())) / 10_000) as i64;
    let seller_net = gross.0.max(0) - platform_fee;

    let referral_reward = if has_referrer {
        (((g * i128::from(referral_bps.as_u16())) / 10_000) as i64).min(platform_fee)
    } else {
        0
    };

    debug_assert_eq!(platform_fee + seller_net, gross.0.max(0));

    OrderLineSplit {
        gross: Kopecks(gross.0.max(0)),
        applied_fee_bps: fee_bps,
        platform_fee: Kopecks(platform_fee),
        referral_reward: Kopecks(referral_reward),
        platform_net: Kopecks(platform_fee - referral_reward),
        seller_net: Kopecks(seller_net),
    }
}

pub fn validate_commission_change(
    previous: FeeBps,
    next: FeeBps,
    notice_days: i64,
) -> Result<ChangeSeverity, CommissionError> {
    if next > previous {
        if notice_days < MIN_INCREASE_NOTICE_DAYS {
            return Err(CommissionError::NoticePeriodTooShort {
                required_days: MIN_INCREASE_NOTICE_DAYS,
                provided_days: notice_days,
            });
        }
        return Ok(ChangeSeverity::TariffIncrease);
    }
    if next < previous {
        return Ok(ChangeSeverity::Beneficial);
    }
    Ok(ChangeSeverity::Editorial)
}

pub fn validate_inn_checksum(inn: &str) -> Result<(), CommissionError> {
    let digits: Vec<u32> = inn.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() != inn.len() {
        return Err(CommissionError::InvalidInnChecksum);
    }
    match digits.as_slice() {
        [d0, d1, d2, d3, d4, d5, d6, d7, d8, d9] => {
            let weights = [2, 4, 10, 3, 5, 9, 4, 6, 8];
            let sum: u32 = [d0, d1, d2, d3, d4, d5, d6, d7, d8]
                .iter()
                .zip(weights)
                .map(|(d, w)| **d * w)
                .sum();
            if (sum % 11) % 10 == *d9 {
                Ok(())
            } else {
                Err(CommissionError::InvalidInnChecksum)
            }
        }
        [d0, d1, d2, d3, d4, d5, d6, d7, d8, d9, d10, d11] => {
            let w11 = [7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
            let w12 = [3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
            let s11: u32 = [d0, d1, d2, d3, d4, d5, d6, d7, d8, d9]
                .iter()
                .zip(w11)
                .map(|(d, w)| **d * w)
                .sum();
            let s12: u32 = [d0, d1, d2, d3, d4, d5, d6, d7, d8, d9, d10]
                .iter()
                .zip(w12)
                .map(|(d, w)| **d * w)
                .sum();
            if (s11 % 11) % 10 == *d10 && (s12 % 11) % 10 == *d11 {
                Ok(())
            } else {
                Err(CommissionError::InvalidInnChecksum)
            }
        }
        _ => Err(CommissionError::InvalidInnChecksum),
    }
}

pub fn elba_vat_str(vat_code: Option<i32>) -> &'static str {
    match vat_code {
        Some(0) => "nds0",
        Some(5) => "nds5",
        Some(7) => "nds7",
        Some(10) => "nds10",
        Some(20) => "nds20",
        Some(22) => "nds22",
        _ => "withoutNds",
    }
}

/// Выделение включённого в цену НДС в копейках по расчётной ставке:
/// для 5% -> 5/105, 7% -> 7/107, 10% -> 10/110, 20% -> 20/120, 22% -> 22/122.
pub fn vat_included_kopecks(gross_kopecks: i64, vat_code: Option<i32>) -> i64 {
    let gross = i128::from(gross_kopecks.max(0));
    match vat_code {
        Some(rate @ (5 | 7 | 10 | 20 | 22)) => {
            let r = i128::from(rate);
            ((gross * r + (100 + r) / 2) / (100 + r)) as i64
        }
        _ => 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaleLegalModel {
    DirectPlatform,
    Agent,
    SublicensePlatform,
}

impl SaleLegalModel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectPlatform => "direct_platform",
            Self::Agent => "agent",
            Self::SublicensePlatform => "sublicense_platform",
        }
    }

    pub const fn uses_agent_fiscal_tags(self) -> bool {
        matches!(self, Self::Agent)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VatB2bStrategy {
    BlockB2bAllowB2c,
    SublicenseDirect,
    AgentVatJournal,
}

impl VatB2bStrategy {
    pub fn from_db(raw: &str) -> Self {
        match raw {
            "block_b2b_allow_b2c" => Self::BlockB2bAllowB2c,
            "agent_vat_journal" => Self::AgentVatJournal,
            _ => Self::SublicenseDirect,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BlockB2bAllowB2c => "block_b2b_allow_b2c",
            Self::SublicenseDirect => "sublicense_direct",
            Self::AgentVatJournal => "agent_vat_journal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElbaB2bDecision {
    pub allowed: bool,
    pub is_agent_sale: bool,
    pub sale_legal_model: SaleLegalModel,
    pub elba_vat: &'static str,
    pub applied_vat_code: Option<i32>,
    pub close_kind: &'static str,
    pub requires_vat_journal: bool,
    pub reason: &'static str,
}

/// Допуск модуля к B2B-выставлению счетов через Контур.Эльбу и корп. карты.
/// 1) Прямые продажи ООО «АЛЬФА - ИТ» разрешены всегда без признака агента и без комиссии (0 bps).
/// 2) Самозанятые (НПД) и ИП/ООО без НДС допускаются как агент с УПД-2 (`withoutNds`) без журнала с/ф.
/// 3) Сторонние авторы с НДС (5/7/10/20/22%) управляются стратегией `VatB2bStrategy`:
///    - `BlockB2bAllowB2c`: только карты физлиц, B2B Эльба закрыта;
///    - `SublicenseDirect`: при согласии автора на сублицензию (ст. 1238 ГК РФ) B2B идёт от ООО «АЛЬФА - ИТ» со ставкой НДС площадки, без агента и без Журнала с/ф;
///    - `AgentVatJournal`: агентский УПД-1 с НДС принципала и обязательным ежеквартальным Журналом с/ф (ст. 174 НК РФ).
pub fn evaluate_elba_b2b_v2(
    is_direct_alfa_it: bool,
    legal_type: &str,
    seller_vat_code: Option<i32>,
    strategy: VatB2bStrategy,
    platform_direct_vat_code: Option<i32>,
    author_sublicense_opted_in: bool,
) -> ElbaB2bDecision {
    let normalized_seller_vat = if legal_type == "self_employed_npd" {
        None
    } else {
        seller_vat_code
    };
    let seller_elba_vat = elba_vat_str(normalized_seller_vat);
    let seller_has_positive_vat = matches!(normalized_seller_vat, Some(5 | 7 | 10 | 20 | 22));

    if is_direct_alfa_it {
        let direct_vat = platform_direct_vat_code.or(normalized_seller_vat);
        let direct_has_vat = matches!(direct_vat, Some(5 | 7 | 10 | 20 | 22));
        return ElbaB2bDecision {
            allowed: true,
            is_agent_sale: false,
            sale_legal_model: SaleLegalModel::DirectPlatform,
            elba_vat: elba_vat_str(direct_vat),
            applied_vat_code: direct_vat,
            close_kind: if direct_has_vat { "upd1" } else { "upd2" },
            requires_vat_journal: false,
            reason: "Прямая продажа ООО «АЛЬФА - ИТ» (без признака агента и без журнала посредника)",
        };
    }

    if !seller_has_positive_vat {
        return ElbaB2bDecision {
            allowed: true,
            is_agent_sale: true,
            sale_legal_model: SaleLegalModel::Agent,
            elba_vat: seller_elba_vat,
            applied_vat_code: normalized_seller_vat,
            close_kind: "upd2",
            requires_vat_journal: false,
            reason: "Агентская B2B-продажа без НДС (УПД-2, журнал счетов-фактур не требуется)",
        };
    }

    match strategy {
        VatB2bStrategy::BlockB2bAllowB2c => ElbaB2bDecision {
            allowed: false,
            is_agent_sale: true,
            sale_legal_model: SaleLegalModel::Agent,
            elba_vat: seller_elba_vat,
            applied_vat_code: normalized_seller_vat,
            close_kind: "upd1",
            requires_vat_journal: true,
            reason: "B2B-счета для авторов с НДС отключены (разрешена только продажа физлицам по картам B2C)",
        },
        VatB2bStrategy::SublicenseDirect => {
            if !author_sublicense_opted_in {
                return ElbaB2bDecision {
                    allowed: false,
                    is_agent_sale: true,
                    sale_legal_model: SaleLegalModel::Agent,
                    elba_vat: seller_elba_vat,
                    applied_vat_code: normalized_seller_vat,
                    close_kind: "upd1",
                    requires_vat_journal: false,
                    reason: "Автор с НДС ещё не подтвердил сублицензионное приложение в ЛК (ст. 1238 ГК РФ)",
                };
            }
            let plat_has_vat = matches!(platform_direct_vat_code, Some(5 | 7 | 10 | 20 | 22));
            ElbaB2bDecision {
                allowed: true,
                is_agent_sale: false,
                sale_legal_model: SaleLegalModel::SublicensePlatform,
                elba_vat: elba_vat_str(platform_direct_vat_code),
                applied_vat_code: platform_direct_vat_code,
                close_kind: if plat_has_vat { "upd1" } else { "upd2" },
                requires_vat_journal: false,
                reason: "Сублицензия от имени ООО «АЛЬФА - ИТ» (ст. 1238 ГК РФ): B2B через Эльбу без признака агента и без Журнала счетов-фактур",
            }
        }
        VatB2bStrategy::AgentVatJournal => ElbaB2bDecision {
            allowed: true,
            is_agent_sale: true,
            sale_legal_model: SaleLegalModel::Agent,
            elba_vat: seller_elba_vat,
            applied_vat_code: normalized_seller_vat,
            close_kind: "upd1",
            requires_vat_journal: true,
            reason: "Агентская B2B-продажа с НДС принципала (УПД-1, требуется квартальный Журнал с/ф)",
        },
    }
}

pub fn evaluate_elba_b2b(
    is_direct_alfa_it: bool,
    legal_type: &str,
    vat_code: Option<i32>,
    allow_agent_vat_b2b: bool,
) -> ElbaB2bDecision {
    evaluate_elba_b2b_v2(
        is_direct_alfa_it,
        legal_type,
        vat_code,
        if allow_agent_vat_b2b {
            VatB2bStrategy::AgentVatJournal
        } else {
            VatB2bStrategy::BlockB2bAllowB2c
        },
        None,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_preserves_kopecks_for_dynamic_rates() {
        let split = split_order_line(
            Kopecks(490_000),
            FeeBps::try_new(1_800).unwrap(),
            FeeBps::try_new(500).unwrap(),
            true,
        );
        assert_eq!(split.platform_fee.0 + split.seller_net.0, 490_000);
        assert_eq!(split.platform_fee.0, 88_200);
        assert_eq!(split.referral_reward.0, 24_500);
        assert_eq!(split.platform_net.0, 63_700);
    }

    #[test]
    fn increase_requires_14_days_decrease_is_immediate() {
        let f15 = FeeBps::try_new(1_500).unwrap();
        let f18 = FeeBps::try_new(1_800).unwrap();
        let f12 = FeeBps::try_new(1_200).unwrap();

        assert!(validate_commission_change(f15, f18, 7).is_err());
        assert_eq!(validate_commission_change(f15, f18, 14).unwrap(), ChangeSeverity::TariffIncrease);
        assert_eq!(validate_commission_change(f15, f12, 0).unwrap(), ChangeSeverity::Beneficial);
    }

    #[test]
    fn inn_checksum_validates_10_and_12_digits() {
        assert!(validate_inn_checksum("7707083893").is_ok());
        assert!(validate_inn_checksum("2900000310").is_ok());
        assert!(validate_inn_checksum("500100732259").is_ok());
        assert!(validate_inn_checksum("7707083894").is_err());
    }

    #[test]
    fn elba_b2b_allows_npd_and_no_vat_and_supports_sublicense_or_agent_vat() {
        let direct = evaluate_elba_b2b_v2(
            true,
            "ooo",
            None,
            VatB2bStrategy::BlockB2bAllowB2c,
            Some(5),
            false,
        );
        assert!(direct.allowed);
        assert!(!direct.is_agent_sale);
        assert_eq!(direct.sale_legal_model, SaleLegalModel::DirectPlatform);
        assert!(!direct.sale_legal_model.uses_agent_fiscal_tags());
        assert_eq!(direct.elba_vat, "nds5");
        assert_eq!(direct.close_kind, "upd1");
        assert!(!direct.requires_vat_journal);

        let npd = evaluate_elba_b2b(false, "self_employed_npd", Some(20), false);
        assert!(npd.allowed);
        assert!(npd.is_agent_sale);
        assert_eq!(npd.sale_legal_model, SaleLegalModel::Agent);
        assert_eq!(npd.elba_vat, "withoutNds");
        assert_eq!(npd.close_kind, "upd2");
        assert!(!npd.requires_vat_journal);

        let sublicense_needs_opt_in = evaluate_elba_b2b_v2(
            false,
            "ooo",
            Some(22),
            VatB2bStrategy::SublicenseDirect,
            None,
            false,
        );
        assert!(!sublicense_needs_opt_in.allowed);

        let sublicense_ok = evaluate_elba_b2b_v2(
            false,
            "ooo",
            Some(22),
            VatB2bStrategy::SublicenseDirect,
            None,
            true,
        );
        assert!(sublicense_ok.allowed);
        assert!(!sublicense_ok.is_agent_sale);
        assert_eq!(sublicense_ok.sale_legal_model, SaleLegalModel::SublicensePlatform);
        assert_eq!(sublicense_ok.elba_vat, "withoutNds");
        assert_eq!(sublicense_ok.close_kind, "upd2");
        assert!(!sublicense_ok.requires_vat_journal);

        let agent_vat_allowed = evaluate_elba_b2b(false, "ooo", Some(7), true);
        assert!(agent_vat_allowed.allowed);
        assert!(agent_vat_allowed.is_agent_sale);
        assert_eq!(agent_vat_allowed.close_kind, "upd1");
        assert!(agent_vat_allowed.requires_vat_journal);
    }

    #[test]
    fn included_vat_uses_russian_settlement_fraction() {
        assert_eq!(vat_included_kopecks(105_000, Some(5)), 5_000);
        assert_eq!(vat_included_kopecks(107_000, Some(7)), 7_000);
        assert_eq!(vat_included_kopecks(122_000, Some(22)), 22_000);
        assert_eq!(vat_included_kopecks(490_000, None), 0);
    }
}
