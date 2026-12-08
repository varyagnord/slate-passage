/// Расчёт финансового сплита маркетплейса «Мир OpenCart» (в копейках, без float!)
/// Ставка берётся из снимка тарифа на момент заказа.
/// Реферальная выплата (например 5% = 500 bps) берётся из комиссии площадки — сумма продавца фиксируется при создании заказа.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommissionSplit {
    pub gross_kopecks: i64,
    pub platform_fee_total_kopecks: i64,
    pub referral_reward_kopecks: i64,
    pub platform_net_kopecks: i64,
    pub seller_net_kopecks: i64,
}

pub fn calculate_split(
    gross_kopecks: i64,
    platform_fee_bps: i64,
    referral_reward_bps: i64,
    has_referrer: bool,
) -> CommissionSplit {
    let platform_fee_total = (i128::from(gross_kopecks) * i128::from(platform_fee_bps) / 10_000) as i64;
    let seller_net = gross_kopecks - platform_fee_total;
    let referral_reward = if has_referrer {
        ((i128::from(gross_kopecks) * i128::from(referral_reward_bps) / 10_000) as i64).min(platform_fee_total)
    } else {
        0
    };
    let platform_net = platform_fee_total - referral_reward;

    CommissionSplit {
        gross_kopecks,
        platform_fee_total_kopecks: platform_fee_total,
        referral_reward_kopecks: referral_reward,
        platform_net_kopecks: platform_net,
        seller_net_kopecks: seller_net,
    }
}

/// Расчёт цены с учётом скидки от количества лицензий
pub fn apply_volume_discount(unit_price_kopecks: i64, qty: i64, discount_percent: i64) -> i64 {
    let subtotal = unit_price_kopecks.saturating_mul(qty.max(1));
    let discount = (subtotal * discount_percent.clamp(0, 75)) / 100;
    subtotal - discount
}
