//! Commerce Maturity Suite (v40):
//! - B2B Invoices for ООО / ИП (INN checksum validation, printable HTML, minimal PDF 1.4,
//!   auto-matching incoming bank statement payments by invoice number and INN+amount)
//! - Studio Partner Program (referral codes, tier rates, reward ledger)
//! - Platform & Author Promo Codes (atomic redemption guard)
//! - Module Bundles («Старт магазина на OpenCart»)

use regex_automata::meta::Regex;
use std::sync::LazyLock;

static INVOICE_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"MOC-\d{4}-\d{4,8}").expect("valid invoice regex"));

/// Validates Russian INN (10 digits for legal entities, 12 digits for IP/individuals).
pub fn validate_inn(raw: &str) -> Option<String> {
    let inn: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if !inn.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits: Vec<u32> = inn.bytes().map(|b| (b - b'0') as u32).collect();
    match digits.len() {
        10 => {
            let weights = [2, 4, 10, 3, 5, 9, 4, 6, 8];
            let sum: u32 = weights.iter().zip(digits.iter()).map(|(w, d)| w * d).sum();
            let check = (sum % 11) % 10;
            if check == digits[9] { Some(inn) } else { None }
        }
        12 => {
            let w1 = [7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
            let w2 = [3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
            let c1 = (w1.iter().zip(digits.iter()).map(|(w, d)| w * d).sum::<u32>() % 11) % 10;
            let c2 = (w2.iter().zip(digits.iter()).map(|(w, d)| w * d).sum::<u32>() % 11) % 10;
            if c1 == digits[10] && c2 == digits[11] {
                Some(inn)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn normalize_promo_code(raw: &str) -> Option<String> {
    let up = raw.trim().to_ascii_uppercase();
    if !(3..=32).contains(&up.len()) {
        return None;
    }
    let bytes = up.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return None;
    }
    if bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        Some(up)
    } else {
        None
    }
}

pub fn normalize_ref_code(raw: &str) -> Option<String> {
    let up = raw.trim().to_ascii_uppercase();
    if !(4..=24).contains(&up.len()) {
        return None;
    }
    let bytes = up.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return None;
    }
    if bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        Some(up)
    } else {
        None
    }
}

/// Computes integer-safe bundle discount in kopecks without floating-point rounding drift.
pub fn bundle_pricing_kopecks(sum_kopecks: i64, discount_percent: i16) -> (i64, i64) {
    let clamped = discount_percent.clamp(0, 50) as i64;
    let discount = (sum_kopecks.max(0) * clamped) / 100;
    let final_price = (sum_kopecks.max(0) - discount).max(0);
    (discount, final_price)
}

/// Computes promo discount in kopecks without floating-point drift.
pub fn promo_discount_kopecks(amount_kopecks: i64, discount_percent: i16) -> i64 {
    let clamped = discount_percent.clamp(1, 70) as i64;
    (amount_kopecks.max(0) * clamped) / 100
}

/// Extracts `MOC-YYYY-NNNN` invoice number from a bank payment purpose string.
pub fn extract_invoice_number(purpose: &str) -> Option<String> {
    let upper = purpose.to_ascii_uppercase();
    let mut hits = INVOICE_NUM_RE.find_iter(upper.as_bytes());
    let hit = hits.next()?;
    if hits.next().is_some()
        || upper[..hit.start()].ends_with(|c: char| c.is_alphanumeric() || c == '_')
        || upper[hit.end()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(upper[hit.start()..hit.end()].to_owned())
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn format_rub_plain(kopecks: i64) -> String {
    let rub = kopecks / 100;
    let kop = (kopecks % 100).abs();
    format!("{rub}.{kop:02} RUB")
}

/// Generates a minimal, valid printable PDF 1.4 invoice document (ASCII-safe summary + reference)
/// without adding heavy PDF dependencies. Full Russian printable version is served via HTML `@media print`.
pub fn render_minimal_invoice_pdf(
    invoice_number: &str,
    company_inn: &str,
    amount_kopecks: i64,
    purpose: &str,
    due_date: &str,
) -> Vec<u8> {
    let pdf_esc = |s: &str| {
        s.chars()
            .filter(|c| c.is_ascii() && *c >= ' ')
            .map(|c| match c {
                '\\' => "\\\\".to_owned(),
                '(' => "\\(".to_owned(),
                ')' => "\\)".to_owned(),
                _ => c.to_string(),
            })
            .collect::<String>()
    };
    let lines = [
        "Mir OpenCart - B2B Invoice (PDF copy)".to_owned(),
        format!("Invoice: {}", pdf_esc(invoice_number)),
        format!("Buyer INN: {}", pdf_esc(company_inn)),
        format!("Amount: {}", format_rub_plain(amount_kopecks)),
        format!("Due date: {}", pdf_esc(due_date)),
        format!("Purpose: {}", pdf_esc(&translit_ru(purpose))),
        "Full localized invoice with stamp/signature lines is available in HTML print view.".to_owned(),
    ];
    let mut stream = String::from("BT\n/F1 12 Tf\n50 760 Td\n18 TL\n");
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            stream.push_str("T*\n");
        }
        stream.push('(');
        stream.push_str(line);
        stream.push_str(") Tj\n");
    }
    stream.push_str("ET\n");

    let mut out = Vec::with_capacity(1024);
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize];

    let mut push_obj = |body: &str| {
        offsets.push(out.len());
        let id = offsets.len() - 1;
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };

    push_obj("<< /Type /Catalog /Pages 2 0 R >>");
    push_obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    push_obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>");
    push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    push_obj(&format!(
        "<< /Length {} >>\nstream\n{stream}endstream",
        stream.len()
    ));

    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

/// Attempts to auto-match an incoming bank payment against an open B2B invoice.
/// Matches only by explicit invoice number in purpose and exact `(inn, amount_kopecks)`.
pub async fn auto_match_bank_payment(
    db: &sqlx::PgPool,
    inn: &str,
    amount_kopecks: i64,
    purpose: &str,
    bank_source: &str,
    bank_reference: &str,
) -> Result<Option<uuid::Uuid>, sqlx::Error> {
    let (Some(number), Some(inn)) = (extract_invoice_number(purpose), validate_inn(inn)) else {
        return Ok(None);
    };
    let bank_reference = bank_reference.trim();
    if !matches!(bank_source, "sber" | "tochka" | "tbank")
        || !(1..=128).contains(&bank_reference.chars().count()) {
        return Ok(None);
    }
    let mut tx = db.begin().await?;
    let Some(invoice_id) = sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT id FROM b2b_invoices
         WHERE status = 'issued' AND invoice_number = $1 AND amount_kopecks = $2 AND inn = $3
           AND NOT EXISTS (SELECT FROM b2b_invoices WHERE bank_source=$4 AND bank_reference=$5)
         FOR UPDATE",
    ).bind(number).bind(amount_kopecks).bind(inn).bind(bank_source).bind(bank_reference)
        .fetch_optional(&mut *tx).await? else { return Ok(None) };
    let order_id: Option<uuid::Uuid> = sqlx::query_scalar(
        "UPDATE b2b_invoices
         SET status = 'paid',
             bank_source = $2,
             bank_reference = left($3, 128),
             upd_status = 'pending',
             paid_at = now(),
             updated_at = now()
         WHERE id = $1 AND status = 'issued'
         RETURNING order_id",
    )
    .bind(invoice_id)
    .bind(bank_source)
    .bind(bank_reference.trim())
    .fetch_optional(&mut *tx)
    .await?
    .flatten();

    if let Some(oid) = order_id {
        let paid_row: Option<(uuid::Uuid, i64)> = sqlx::query_as(
            "UPDATE orders
             SET status = 'paid', paid_at = coalesce(paid_at, now())
             WHERE id = $1 AND status = 'pending' AND EXISTS (SELECT FROM b2b_invoices b WHERE b.id=$2 AND b.order_id=orders.id AND b.buyer_id=orders.buyer_id AND b.amount_kopecks=orders.total_kopecks)
             RETURNING buyer_id, total_kopecks",
        )
        .bind(oid).bind(invoice_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((buyer_id, total)) = paid_row {
            accrue_partner_reward_tx(&mut tx, oid, total, buyer_id).await?;
        } else {
            return Ok(None);
        }
    }
    tx.commit().await?;
    Ok(Some(invoice_id))
}


/// Transliterates Russian Cyrillic into readable ASCII for lightweight PDF 1.4 copies.
pub fn translit_ru(input: &str) -> String {
    if input.is_ascii() {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        let mapped = match ch {
            'А' | 'а' => "a", 'Б' | 'б' => "b", 'В' | 'в' => "v", 'Г' | 'г' => "g",
            'Д' | 'д' => "d", 'Е' | 'е' | 'Ё' | 'ё' => "e", 'Ж' | 'ж' => "zh",
            'З' | 'з' => "z", 'И' | 'и' | 'Й' | 'й' => "i", 'К' | 'к' => "k",
            'Л' | 'л' => "l", 'М' | 'м' => "m", 'Н' | 'н' => "n", 'О' | 'о' => "o",
            'П' | 'п' => "p", 'Р' | 'р' => "r", 'С' | 'с' => "s", 'Т' | 'т' => "t",
            'У' | 'у' => "u", 'Ф' | 'ф' => "f", 'Х' | 'х' => "h", 'Ц' | 'ц' => "ts",
            'Ч' | 'ч' => "ch", 'Ш' | 'ш' => "sh", 'Щ' | 'щ' => "sch", 'Ъ' | 'ъ' | 'Ь' | 'ь' => "",
            'Ы' | 'ы' => "y", 'Э' | 'э' => "e", 'Ю' | 'ю' => "yu", 'Я' | 'я' => "ya",
            '«' | '»' | '"' => "'", '—' | '–' => "-", '№' => "No.", '₽' => "RUB",
            c if c.is_ascii() => { out.push(c); continue; }
            _ => " ",
        };
        if ch.is_uppercase() && !mapped.is_empty() {
            let mut chars = mapped.chars();
            if let Some(first) = chars.next() {
                for u in first.to_uppercase() { out.push(u); }
                out.push_str(chars.as_str());
            }
        } else {
            out.push_str(mapped);
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct SupplierRequisites {
    pub name: String,
    pub inn: String,
    pub kpp: String,
    pub ogrn: String,
    pub address: String,
    pub bank_name: String,
    pub bik: String,
    pub account: String,
    pub corr_account: String,
}

pub fn supplier_requisites_from_env() -> SupplierRequisites {
    let get = |k: &str, d: &str| std::env::var(k).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_owned());
    SupplierRequisites {
        name: get("B2B_SUPPLIER_NAME", "ООО «АЛЬФА - ИТ»"),
        inn: get("B2B_SUPPLIER_INN", "2900000310"),
        kpp: get("B2B_SUPPLIER_KPP", "290001001"),
        ogrn: get("B2B_SUPPLIER_OGRN", "1232900006239"),
        address: get("B2B_SUPPLIER_ADDRESS", "166000, Ненецкий АО, г. Нарьян-Мар, ул. Октябрьская, д. 11, кв. 6"),
        bank_name: get("B2B_SUPPLIER_BANK", "Укажите B2B_SUPPLIER_BANK в .env"),
        bik: get("B2B_SUPPLIER_BIK", "000000000"),
        account: get("B2B_SUPPLIER_ACCOUNT", "00000000000000000000"),
        corr_account: get("B2B_SUPPLIER_CORR_ACCOUNT", "00000000000000000000"),
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct InnLookupResult {
    pub found: bool,
    pub company_name: String,
    pub kpp: String,
    pub ogrn: String,
    pub legal_address: String,
}

/// Optional server-side DaData INN autofill. Strictly connects only to `suggestions.dadata.ru` over HTTPS.
pub async fn lookup_inn_dadata(inn: &str) -> InnLookupResult {
    let empty = InnLookupResult {
        found: false,
        company_name: String::new(),
        kpp: String::new(),
        ogrn: String::new(),
        legal_address: String::new(),
    };
    let Ok(api_key) = std::env::var("DADATA_API_KEY") else {
        return empty;
    };
    let key = api_key.trim();
    if key.is_empty() {
        return empty;
    }
    static DADATA_HTTP: std::sync::LazyLock<Option<reqwest::Client>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(4))
                .pool_idle_timeout(std::time::Duration::from_secs(90))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        });
    let Some(client) = DADATA_HTTP.as_ref() else {
        return empty;
    };
    let resp = client
        .post("https://suggestions.dadata.ru/suggestions/api/4_1/rs/findById/party")
        .header("Authorization", format!("Token {key}"))
        .json(&serde_json::json!({ "query": inn }))
        .send()
        .await;
    let Ok(r) = resp else { return empty };
    if !r.status().is_success() {
        return empty;
    }
    let Ok(val) = r.json::<serde_json::Value>().await else { return empty };
    let Some(first) = val.get("suggestions").and_then(|s| s.as_array()).and_then(|a| a.first()) else {
        return empty;
    };
    let data = first.get("data");
    InnLookupResult {
        found: true,
        company_name: first
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned(),
        kpp: data
            .and_then(|d| d.get("kpp"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned(),
        ogrn: data
            .and_then(|d| d.get("ogrn"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned(),
        legal_address: data
            .and_then(|d| d.get("address"))
            .and_then(|a| a.get("value"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned(),
    }
}

/// Atomically credits the referring studio partner ledger once per paid order.
pub async fn accrue_partner_reward_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    order_id: uuid::Uuid,
    order_total_kopecks: i64,
    buyer_id: uuid::Uuid,
) -> Result<bool, sqlx::Error> {
    if order_total_kopecks <= 0 {
        return Ok(false);
    }
    let partner: Option<(uuid::Uuid, i16)> = sqlx::query_as(
        "SELECT sp.user_id, sp.commission_bps
         FROM orders o
         JOIN studio_partner_profiles sp ON sp.user_id = o.referral_user_id
         WHERE o.id = $1
           AND sp.status = 'active'
           AND sp.user_id <> $2 AND o.buyer_id=$2 AND o.status='paid'
           AND NOT EXISTS (SELECT FROM cloudpayments_orders c WHERE c.order_id=o.id AND (c.is_test OR c.smoke))
           AND NOT EXISTS (SELECT FROM business_orders b WHERE b.order_id=o.id AND b.is_test)
         FOR UPDATE OF o",
    )
    .bind(order_id)
    .bind(buyer_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((partner_id, comm_bps)) = partner else {
        return Ok(false);
    };
    let already: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM studio_partner_ledger WHERE order_id = $1 AND entry_kind = 'reward')",
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?;
    if already {
        return Ok(false);
    }
    // Each seller's cap is fixed at checkout, never recomputed using today's tariff.
    // Avoid overflow and never use another line's margin to fund a zero-fee sale.
    let reward: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(least(
            trunc(i.line_total_kopecks::numeric * $2::integer / 10000),
            trunc(i.platform_fee_kopecks::numeric *
                CASE WHEN i.referral_payout_capped THEN i.partner_cap_bps ELSE 10000 END / 10000)
         )),0)::bigint FROM order_items i WHERE i.order_id=$1 AND i.refunded_by IS NULL
           AND i.seller_id<>$3 AND i.sale_legal_model<>'direct_platform'
           AND i.line_total_kopecks>0 AND i.platform_fee_kopecks>0"
    ).bind(order_id).bind(i32::from(comm_bps.clamp(0,3000))).bind(partner_id)
     .fetch_one(&mut **tx).await?;
    if reward <= 0 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO studio_partner_ledger (partner_user_id, order_id, entry_kind, amount_kopecks, status, note)
         VALUES ($1, $2, 'reward', $3, 'posted', 'Партнёрское вознаграждение за оплаченный заказ')",
    )
    .bind(partner_id)
    .bind(order_id)
    .bind(reward)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE studio_partner_profiles
         SET balance_kopecks = balance_kopecks + $2,
             total_earned_kopecks = total_earned_kopecks + $2,
             total_referrals = total_referrals + 1,
             updated_at = now()
         WHERE user_id = $1",
    )
    .bind(partner_id)
    .bind(reward)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

/// Atomically redeems a platform promo code while enforcing `max_uses` and `per_buyer_limit`.
pub async fn redeem_promo_atomic(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    code: &str,
    user_id: uuid::Uuid,
    order_id: Option<uuid::Uuid>,
    order_amount_kopecks: i64,
) -> Result<Option<i64>, sqlx::Error> {
    let Some(norm) = normalize_promo_code(code) else {
        return Ok(None);
    };
    let row: Option<(uuid::Uuid, i16, i64, i32)> = sqlx::query_as(
        "UPDATE platform_promo_codes
         SET used_count = used_count + 1
         WHERE code = $1
           AND enabled
           AND starts_at <= now()
           AND (expires_at IS NULL OR expires_at > now())
           AND (max_uses IS NULL OR used_count < max_uses)
           AND min_order_kopecks <= $2
           AND (SELECT count(*) FROM platform_promo_redemptions r WHERE r.promo_id = platform_promo_codes.id AND r.user_id = $3) < per_buyer_limit
         RETURNING id, discount_percent, min_order_kopecks, per_buyer_limit",
    )
    .bind(&norm)
    .bind(order_amount_kopecks.max(0))
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((promo_id, disc, _min, _lim)) = row else {
        return Ok(None);
    };
    let discount = promo_discount_kopecks(order_amount_kopecks, disc);
    sqlx::query(
        "INSERT INTO platform_promo_redemptions (promo_id, user_id, order_id, discount_kopecks)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(promo_id)
    .bind(user_id)
    .bind(order_id)
    .bind(discount)
    .execute(&mut **tx)
    .await?;
    Ok(Some(discount))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inn_validation_checks_control_digits() {
        assert_eq!(validate_inn("7707083893"), Some("7707083893".into())); // Sberbank 10-digit valid INN
        assert_eq!(validate_inn("7707083894"), None);
        assert_eq!(validate_inn("12345"), None);
    }

    #[test]
    fn extracts_invoice_number_from_purpose() {
        assert_eq!(
            extract_invoice_number("Оплата по счёту moc-2026-1005 за модули без НДС"),
            Some("MOC-2026-1005".into())
        );
        assert_eq!(extract_invoice_number("Просто перевод"), None);
        for bad in ["MOC-2026-123456789", "XMOC-2026-1234", "MOC-2026-1234 MOC-2026-1235"] {
            assert_eq!(extract_invoice_number(bad), None);
        }
    }

    #[test]
    fn bundle_and_promo_math_is_integer_safe() {
        assert_eq!(bundle_pricing_kopecks(100_000, 15), (15_000, 85_000));
        assert_eq!(promo_discount_kopecks(50_000, 10), 5_000);
    }

    #[test]
    fn renders_valid_minimal_pdf() {
        let pdf = render_minimal_invoice_pdf("MOC-2026-1001", "7707083893", 199_000, "Order #1", "31.12.2026");
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        assert!(pdf.ends_with(b"%%EOF\n"));
    }

    #[test]
    fn transliterates_russian_text_for_pdf() {
        assert_eq!(translit_ru("ООО Мир OpenCart №1"), "OOO Mir OpenCart No.1");
    }
}
