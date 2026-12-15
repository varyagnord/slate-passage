use super::{
    admin_access,
    auth::{AdminSession, require_same_origin},
    payout_treasury::account_digest,
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::elba,
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, State},
    http::HeaderMap,
    response::{Redirect, Response},
};
use miropencart_templates::exchange::SettlementPage;
use serde::Deserialize;

const BANKS: [(&str, &str, &str); 4] = [
    ("tbank", "Т-Банк", "044525974"),
    ("tochka", "Точка", "044525104"),
    ("sber", "Сбер", "044030653"),
    ("kontur", "Контур.Банк", "046577904"),
];

fn accounts(settings: &elba::Settings) -> serde_json::Value {
    let mut map = serde_json::json!({});
    for (code, _, bik) in BANKS {
        let mut found = settings.banks.iter().filter(|v| {
            v.bik == bik
                && v.account.starts_with("40702810")
                && account_digest(bik, &v.account).is_ok()
        });
        if let (Some(b), None) = (found.next(), found.next()) {
            map[code] = serde_json::json!(b);
        }
    }
    map
}

pub async fn editor(
    State(s): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    if admin.user_id != admin_access::OWNER {
        return Err(AppError::Forbidden);
    }
    let (revision,base,market,support,exchange,proposal,scope)=sqlx::query_as::<_,(i64,String,String,String,String,String,String)>("SELECT revision,base,market,support,exchange,proposal,proposal_scope FROM settlement_profiles ORDER BY revision DESC LIMIT 1")
 .fetch_optional(&s.db).await?.unwrap_or((0,"tbank".into(),"inherit".into(),"inherit".into(),"inherit".into(),"none".into(),"exchange".into()));
    let cfg = elba::stored(&s)
        .await?
        .map(|(cfg, _)| cfg)
        .unwrap_or_default();
    let map = accounts(&cfg);
    let mut banks = Vec::new();
    for (code, label, _) in BANKS {
        let number = map[code]["account"].as_str().unwrap_or("");
        let digest =
            account_digest(map[code]["bik"].as_str().unwrap_or(""), number).unwrap_or_default();
        let last:Option<String>=sqlx::query_scalar("SELECT to_char(max(as_of) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM payout_bank_statements WHERE bank=$1 AND source_digest=$2 AND bank_api").bind(code).bind(digest).fetch_one(&s.db).await?;
        banks.push((
            code,
            label,
            number.get(16..).unwrap_or("").to_string(),
            last.unwrap_or_default(),
            crate::services::payout_bank::BankClient::configured(code),
        ));
    }
    let rows = vec![
        ("base", "Вся платформа", base),
        ("market", "Модули", market),
        ("support", "Поддержка", support),
        ("exchange", "Биржа", exchange),
    ];
    Ok(visitor::no_store(HtmlTemplate(SettlementPage {
        lang,
        banks,
        revision,
        rows,
        proposal,
        scope,
    })))
}
#[derive(Deserialize)]
pub struct FormData {
    revision: i64,
    base: String,
    market: String,
    support: String,
    exchange: String,
    proposal: String,
    scope: String,
}
pub async fn save(
    State(s): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<FormData>,
) -> Result<Redirect, AppError> {
    require_same_origin(&s, &headers)?;
    let mut tx = admin_access::management(&s, admin).await?;
    let (mode,) =
        sqlx::query_as::<_, (String,)>("SELECT mode FROM payout_policy WHERE singleton FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
    let revision: i64 =
        sqlx::query_scalar("SELECT coalesce(max(revision),0) FROM settlement_profiles")
            .fetch_one(&mut *tx)
            .await?;
    if revision != f.revision {
        return Err(AppError::BadRequest(
            "Настройки уже изменились. Обновите страницу.".into(),
        ));
    }
    if mode != "operating" {
        return Err(AppError::BadRequest(
            "Сначала проверьте действующие номинальные счета в разделе выплат.".into(),
        ));
    }
    let bad = || {
        AppError::BadRequest(
            "Проверьте выбор банка и наличие одного действующего рублёвого счёта в Эльбе.".into(),
        )
    };
    let cfg = sqlx::query_scalar::<_, sqlx::types::Json<elba::Settings>>(
        "SELECT config FROM elba_settings FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(bad)?;
    if cfg.test
        || !matches!(
            f.proposal.as_str(),
            "none" | "cyclops" | "tochka" | "tbank" | "sber" | "cloudpayments"
        )
        || !matches!(f.scope.as_str(), "exchange" | "market" | "support" | "all")
    {
        return Err(bad());
    }
    let map = accounts(&cfg);
    for key in [&f.base, &f.market, &f.exchange, &f.support] {
        if key != "inherit" && map.get(key.as_str()).is_none() {
            return Err(bad());
        }
    }
    let market = if f.market == "inherit" {
        &f.base
    } else {
        &f.market
    };
    let bank_id = map[market.as_str()]["id"].as_str().ok_or_else(bad)?;
    if f.base=="inherit"||sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM payout_nominal_accounts WHERE organization=$1 AND elba_bank_id=ANY($2))").bind(&cfg.organization).bind([&f.base,&f.market,&f.exchange,&f.support].into_iter().filter_map(|k| map[k.as_str()]["id"].as_str()).collect::<Vec<_>>()).fetch_one(&mut *tx).await?{return Err(bad());}
    sqlx::query("INSERT INTO settlement_profiles(owner_id,base,market,support,exchange,accounts,proposal,proposal_scope) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
 .bind(admin.user_id).bind(&f.base).bind(&f.market).bind(&f.support).bind(&f.exchange).bind(&map).bind(&f.proposal).bind(&f.scope).execute(&mut *tx).await?;
    sqlx::query("UPDATE payout_policy SET preferred_bank=$1,revision=revision+1 WHERE singleton")
        .bind(market)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE elba_settings SET config=jsonb_set(config,'{bank_id}',to_jsonb($1::text)) WHERE singleton").bind(bank_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/admin/payments/settlement"))
}
