use super::{admin_access::OWNER, auth::AdminSession, media::seller_id, visitor::no_store};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::{Redirect, Response},
};
use miropencart_templates::{AuthorPayouts, BalanceRow, BankPayouts, Policy, TrialRow};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

const HOME: &str = "/admin/payouts";
pub(super) fn bad(message: &str) -> AppError {
    AppError::BadRequest(message.into())
}
pub(super) fn owner(a: AdminSession) -> Result<(), AppError> {
    if a.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    Ok(())
}
pub(super) async fn strong(
    tx: &mut Transaction<'_, Postgres>,
    a: AdminSession,
) -> Result<(), AppError> {
    owner(a)?;
    let ready:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM admin_live_sessions WHERE user_id=$1 AND token_hash=$2 AND key_fresh)")
        .bind(a.user_id).bind(a.digest.as_slice()).fetch_one(&mut **tx).await?;
    if !ready {
        return Err(bad(
            "Подтвердите операцию ключом в разделе банков и выплат.",
        ));
    }
    Ok(())
}
pub(super) async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    actor: Uuid,
    action: &str,
    details: serde_json::Value,
) -> Result<(), AppError> {
    sqlx::query("INSERT INTO payout_policy_events(actor,action,details) VALUES($1,$2,$3)")
        .bind(actor)
        .bind(action)
        .bind(details)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
pub(super) fn amount(k: i64) -> String {
    if k == 0 {
        return "0 ₽".into();
    }
    let n = k.unsigned_abs();
    format!(
        "{}{},{:02} ₽",
        if k < 0 { "−" } else { "" },
        n / 100,
        n % 100
    )
}
async fn policy(s: &AppState) -> Result<Policy, AppError> {
    let (mode,bank,rev,start,min_business,min_tochka,min_tbank,account):(String,String,i64,String,i64,i64,i64,Option<Uuid>)=
        sqlx::query_as("SELECT mode,preferred_bank,revision,to_char(starts_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),min_business,min_npd_tochka,min_npd_tbank,nominal_account FROM payout_policy WHERE singleton")
        .fetch_one(&s.db).await?;
    Ok(Policy {
        mode,
        bank,
        rev,
        start,
        min_business: min_business / 100,
        min_tochka: min_tochka / 100,
        min_tbank: min_tbank / 100,
        account: account.map(|id| id.to_string()).unwrap_or_default(),
    })
}
async fn balances(s: &AppState, seller: Option<Uuid>) -> Result<Vec<BalanceRow>, AppError> {
    let rows:Vec<(String,String,String,i64,i64,i64,i64,i64,i64,i64,i64)>=sqlx::query_as(
        "SELECT u.display_name,coalesce(r.mode,'unclassified'),v.source,
        coalesce(sum(v.remaining) FILTER(WHERE v.available_after>now() AND v.check_state='matched'),0)::bigint,
        coalesce(sum(g.free) FILTER(WHERE g.group_free>=CASE WHEN sp.tax_regime<>'npd' THEN p.min_business WHEN g.preferred_bank='tochka' THEN p.min_npd_tochka WHEN g.preferred_bank='tbank' THEN p.min_npd_tbank END AND NOT payout_seller_blocked(v.seller_id)
          AND sp.verified_at IS NOT NULL AND sp.payout_state='ready' AND k.inn=sp.inn AND k.usable_after<=now()),0)::bigint,
        coalesce(sum(x.booked),0)::bigint,coalesce(sum(x.sent),0)::bigint,
        count(*) FILTER(WHERE v.check_state<>'matched' OR r.order_id IS NULL),count(*),
        coalesce(sum(greatest(0,v.remaining-coalesce(x.booked,0)-coalesce(x.sent,0))) FILTER(WHERE v.available_after<=now()),0)::bigint,
        coalesce(sum((SELECT coalesce(sum(a.amount),0) FROM payout_item_commitments a WHERE a.item_id=v.item_id AND a.state IN ('submitted','exported','unknown'))),0)::bigint
        FROM payout_sale_balances v JOIN users u ON u.id=v.seller_id JOIN payout_policy p ON p.singleton
        LEFT JOIN seller_profiles sp ON sp.user_id=v.seller_id
        LEFT JOIN LATERAL(SELECT inn,usable_after FROM payout_recipient_versions WHERE seller_id=v.seller_id ORDER BY id DESC LIMIT 1) k ON true
        LEFT JOIN payout_funding_groups g ON g.item_id=v.item_id LEFT JOIN payout_item_totals x ON x.item_id=v.item_id
        LEFT JOIN payout_order_routes r ON r.order_id=v.order_id WHERE v.paid_at>=p.starts_at AND ($1::uuid IS NULL OR v.seller_id=$1)
        GROUP BY u.id,u.display_name,r.mode,v.source ORDER BY u.display_name,r.mode,v.source")
        .bind(seller).fetch_all(&s.db).await?;
    Ok(rows
        .into_iter()
        .map(
            |(seller, mode, source, held, mature, booked, sent, review, lines, gross_mature, transmitted)| BalanceRow {
                seller,
                mode,
                source,
                held: amount(held),
                mature: amount(mature),
                booked: amount(booked-transmitted),
                transmitted: amount(transmitted),
                waiting: amount(gross_mature-mature),
                sent: amount(sent),
                review,
                lines,
            },
        )
        .collect())
}
async fn sale_reasons(s:&AppState,seller:Uuid)->Result<Vec<(String,String,String)>,AppError>{
    Ok(sqlx::query_as("SELECT v.order_id::text,m.title,CASE
        WHEN v.check_state<>'matched' OR r.order_id IS NULL THEN 'На сверке · проверяем заказ и источник денег'
        WHEN v.remaining<=0 THEN 'Начисление полностью возвращено'
        WHEN coalesce(x.sent,0)>=v.remaining THEN 'Выплачено'
        WHEN coalesce(x.booked,0)>0 THEN 'Зарезервировано · состояние распоряжения указано в истории выплат'
        WHEN v.available_after>now() THEN 'На удержании до '||to_char(v.available_after AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||' МСК'
        WHEN (v.source NOT IN ('bank_invoice','cloudpayments') AND NOT EXISTS(SELECT FROM npd_orders n WHERE n.order_id=v.order_id)) OR v.sale_legal_model<>'agent' THEN 'Этот способ расчётов пока не подключён к выплатам'
        WHEN sp.legal_type NOT IN ('ooo','ip','self_employed_npd') THEN 'Выплаты для этого типа получателя пока закрыты'
        WHEN k.id IS NULL OR sp.inn IS DISTINCT FROM k.inn OR sp.verified_at IS NULL OR sp.payout_state<>'ready' THEN 'Требуется проверка профиля и реквизитов'
        WHEN k.usable_after>now() THEN 'Реквизиты станут доступны '||to_char(k.usable_after AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')||' МСК'
        WHEN g.item_id IS NULL THEN 'Ожидает принятого отчёта с актуальной суммой и подтверждения поступления'
        WHEN payout_seller_blocked(v.seller_id) THEN 'На сверке · проверяем возвраты и задолженность'
        WHEN g.group_free<CASE WHEN sp.tax_regime<>'npd' THEN p.min_business
          WHEN g.preferred_bank='tochka' THEN p.min_npd_tochka WHEN g.preferred_bank='tbank' THEN p.min_npd_tbank END THEN 'Сумма ниже порога по договору'
        ELSE 'Доступно к выплате' END
        FROM payout_sale_balances v JOIN order_items oi ON oi.id=v.item_id JOIN modules m ON m.id=oi.module_id
        JOIN payout_policy p ON p.singleton JOIN seller_profiles sp ON sp.user_id=v.seller_id
        LEFT JOIN payout_order_routes r ON r.order_id=v.order_id LEFT JOIN payout_item_totals x ON x.item_id=v.item_id
        LEFT JOIN payout_funding_groups g ON v.item_id=g.item_id LEFT JOIN LATERAL
        (SELECT id,inn,usable_after FROM payout_recipient_versions WHERE seller_id=v.seller_id ORDER BY id DESC LIMIT 1) k ON true
        WHERE v.seller_id=$1 AND v.paid_at>=p.starts_at ORDER BY v.paid_at DESC LIMIT 100")
        .bind(seller).fetch_all(&s.db).await?)
}

pub async fn admin(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    owner(a)?;
    let checks_fut = async {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT u.display_name,q.check_date::text,CASE WHEN q.check_date<(now() AT TIME ZONE 'Europe/Moscow')::date THEN 'Проверка устарела' WHEN q.reason='invalid_input' THEN 'Проверьте ИНН и дату' WHEN q.reason='rate_limit' AND q.state='queued' THEN 'Лимит ФНС, повтор автоматически' ELSE CASE q.state WHEN 'expired' THEN 'Проверка устарела' WHEN 'active' THEN 'Статус подтверждён' WHEN 'inactive' THEN 'Статус отсутствует' WHEN 'error' THEN 'Ошибка сервиса' ELSE CASE WHEN q.check_date<(now() AT TIME ZONE 'Europe/Moscow')::date THEN 'Запросите проверку на сегодня' ELSE 'Ожидает проверки' END END END FROM payout_npd_requests q JOIN users u ON u.id=q.seller_id ORDER BY q.id DESC LIMIT 50",
        )
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let sellers_fut = async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT sp.user_id::text,u.display_name FROM seller_profiles sp JOIN users u ON u.id=sp.user_id WHERE sp.verified_at IS NOT NULL AND sp.legal_type<>'individual_free_only' ORDER BY u.display_name",
        )
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let banks_fut = async {
        Ok::<Vec<(String, String)>, AppError>(
            crate::services::elba::checkout_settings(&s)
                .await?
                .filter(|v| !v.test)
                .map(|config| {
                    config
                        .banks
                        .into_iter()
                        .filter(|b| {
                            b.id != config.bank_id && b.account.len() == 20 && b.account.is_ascii()
                        })
                        .map(|b| (b.id, format!("{} · …{}", b.name, &b.account[16..])))
                        .collect()
                })
                .unwrap_or_default(),
        )
    };
    let accounts_fut = async {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT id::text,bank,contract_reference FROM payout_nominal_accounts ORDER BY registered_at DESC",
        )
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let trials_fut = async {
        sqlx::query_as::<_, (Uuid, String, String, i16, i64, String)>(
            "SELECT i.id,t.bank,t.rail,i.position,i.amount,i.state FROM payout_trial_items i JOIN payout_trials t ON t.id=i.trial_id WHERE t.operator_id=$1 ORDER BY t.created_at DESC,i.position LIMIT 60",
        )
        .bind(a.user_id)
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let sync_fut = async {
        sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT CASE s.bank WHEN 'tochka' THEN 'Точка' ELSE 'Т-Банк' END,s.business_day::text,
                CASE s.status WHEN 'done' THEN 'Загружена' WHEN 'pending' THEN 'Ожидается' WHEN 'running' THEN 'Загружается' ELSE 'Требует внимания' END,s.detail
             FROM (SELECT DISTINCT ON (bank,account_digest) bank,account_digest,business_day,status,detail
             FROM payout_statement_sync ORDER BY bank,account_digest,business_day DESC) s ORDER BY s.bank,s.business_day DESC",
        )
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let reports_fut = super::payout_reports::list(&s, None);
    let report_lines_fut = super::payout_reports::lines(&s, None);

    let incidents_fut = async {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT instruction_id::text,operation,reason FROM payout_incidents ORDER BY created_at DESC LIMIT 50",
        )
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let unmatched_fut = async {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT m.operation,coalesce(m.document::text,'без номера распоряжения'),(m.amount::numeric/100)::numeric(20,2)::text FROM payout_bank_postings m
             WHERE NOT EXISTS(SELECT FROM payout_statement_matches d WHERE d.posting_id=m.id) AND NOT EXISTS(SELECT FROM payout_nominal_credits c
               JOIN payout_nominal_accounts n ON n.id=c.account_id WHERE n.bank=m.bank AND c.bank_operation=m.operation AND m.document=c.order_id)
             ORDER BY m.booked_at DESC LIMIT 100",
        )
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let diag_fut = async {
        sqlx::query_as::<_, (String, i64, i64, i64)>(
            "SELECT
               coalesce((SELECT to_char(max(as_of) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI') FROM payout_bank_statements),'ещё нет выписок'),
               (SELECT count(*) FROM payout_incidents),
               (SELECT coalesce(sum(amount),0)::bigint FROM payout_instruction_status WHERE state='unknown'),
               (SELECT count(*) FROM payout_nominal_credits c JOIN orders o ON o.id=c.order_id WHERE o.status='pending')",
        )
        .fetch_one(&s.db)
        .await
        .map_err(AppError::from)
    };
    let coverage_fut = async {
        sqlx::query_as::<_, (String, String, String, String, i64, bool)>(
            "SELECT n.id::text,u.id::text,n.contract_reference,u.display_name,count(m.id),EXISTS(SELECT FROM payout_selected_beneficiaries z WHERE z.seller_id=u.id AND z.account_id=n.id) FROM payout_nominal_accounts n CROSS JOIN seller_profiles sp
             JOIN users u ON u.id=sp.user_id LEFT JOIN modules m ON m.seller_id=sp.user_id AND m.status='published' AND NOT m.is_demo AND NOT m.is_free
             WHERE EXISTS(SELECT FROM payout_beneficiaries b WHERE b.account_id=n.id AND b.seller_id=sp.user_id)
             GROUP BY n.id,n.contract_reference,u.id,u.display_name ORDER BY n.contract_reference,u.display_name",
        )
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let policy_fut = policy(&s);
    let balances_fut = balances(&s, None);
    let instructions_fut = instructions(&s, None);

    let (
        (checks, sellers, banks, accounts, trials, statement_sync, reports, report_lines),
        (incidents, unmatched, diagnostics, coverage, policy, balances, instructions),
    ) = tokio::try_join!(
        async {
            tokio::try_join!(
                checks_fut,
                sellers_fut,
                banks_fut,
                accounts_fut,
                trials_fut,
                sync_fut,
                reports_fut,
                report_lines_fut,
            )
        },
        async {
            tokio::try_join!(
                incidents_fut,
                unmatched_fut,
                diag_fut,
                coverage_fut,
                policy_fut,
                balances_fut,
                instructions_fut,
            )
        },
    )?;

    let rows = trials
        .into_iter()
        .map(|(id, bank, rail, position, n, state)| TrialRow {
            id: id.to_string(),
            bank,
            rail,
            position,
            amount: amount(n),
            label: status(&state).into(),
            state,
        })
        .collect();
    Ok(no_store(HtmlTemplate(BankPayouts {
        lang,
        statement_sync,
        reports,
        report_lines,
        incidents,
        unmatched,
        diagnostics,
        coverage,
        checks,
        sellers,
        banks,
        bank_tochka: crate::services::payout_bank::BankClient::configured("tochka"),
        bank_tbank: crate::services::payout_bank::BankClient::configured("tbank"),
        policy,
        balances,
        instructions,
        pilot: super::payout_treasury::pilot(),
        accounts,
        rows,
        request_id: Uuid::now_v7().to_string(),
    })))
}
pub async fn author(
    State(s): State<AppState>,
    h: HeaderMap,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<Response, AppError> {
    let user = seller_id(&s, &h).await?;
    let (reasons, reports, report_lines, policy, instructions, balances) = tokio::try_join!(
        sale_reasons(&s, user),
        super::payout_reports::list(&s, Some(user)),
        super::payout_reports::lines(&s, Some(user)),
        policy(&s),
        instructions(&s, Some(user)),
        balances(&s, Some(user)),
    )?;
    Ok(no_store(HtmlTemplate(AuthorPayouts {
        pay:super::finance::author(&s,user).await?,
        lang,
        reasons,
        reports,
        report_lines,
        policy,
        instructions,
        balances,
    })))
}
#[derive(Deserialize)]
pub struct Settings {
    revision: i64,
    mode: String,
    bank: String,
    account: Option<String>,
    min_business: i64,
    min_tochka: i64,
    min_tbank: i64,
}
pub async fn save(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    axum::extract::RawForm(raw): axum::extract::RawForm,
) -> Result<Redirect, AppError> {
    let f:Settings=serde_urlencoded::from_bytes(&raw).map_err(|_|bad("Проверьте параметры схемы."))?;
    let mut selected=Vec::new();
    if let Some(account)=f.account.as_deref() {
        for (_,v) in url::form_urlencoded::parse(&raw).filter(|(k,_)|k=="selected") {
            if let Some((scope,user))=v.split_once('/') && scope==account {
                selected.push(Uuid::parse_str(user).map_err(|_|bad("Проверьте список авторов."))?);
            }
        }
        selected.sort_unstable();
        selected.dedup();
    }
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    sqlx::query("SELECT 1 FROM payout_policy WHERE singleton FOR UPDATE").execute(&mut *tx).await?;
    let active:Option<String>=sqlx::query_scalar("SELECT coalesce(nullif(market,'inherit'),base) FROM settlement_profiles ORDER BY revision DESC LIMIT 1").fetch_optional(&mut *tx).await?;
    if active.as_ref().is_some_and(|b| f.mode!="operating" || b!=&f.bank) {
        return Err(bad("Банк задаётся в правилах расчётов платформы."));
    }
    if (f.min_business,f.min_tochka,f.min_tbank)!=(3000,5000,2500){
        return Err(bad("Пороги должны соответствовать опубликованным тарифам."));
    }
    if !matches!(f.mode.as_str(), "operating" | "nominal")
        || (active.is_none() && !matches!(f.bank.as_str(), "tbank" | "tochka"))
        || [f.min_business, f.min_tochka, f.min_tbank]
            .iter()
            .any(|v| !(1..=10_000_000).contains(v))
    {
        return Err(bad("Проверьте режим и пороги выплат."));
    }
    let account = if f.mode == "nominal" {
        let id = f
            .account
            .as_deref()
            .and_then(|v| v.parse::<Uuid>().ok())
            .ok_or_else(|| bad("Сначала зарегистрируйте номинальный счёт и договор банка."))?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM payout_nominal_accounts n JOIN elba_settings e ON e.config->>'organization'=n.organization
                WHERE n.id=$1 AND n.bank=$2 AND (e.config->>'test')::boolean=false AND coalesce(e.config->>'bills','off')<>'off' AND EXISTS(SELECT FROM payout_beneficiaries WHERE account_id=n.id) AND e.config->>'bank_id'<>n.elba_bank_id
                AND EXISTS(SELECT FROM jsonb_array_elements(e.config->'banks') b WHERE b->>'id'=n.elba_bank_id))",
        )
        .bind(id)
        .bind(&f.bank)
        .fetch_one(&mut *tx)
        .await?;
        if !exists {
            return Err(bad(
                "Проверьте банк и подключение номинального счёта в Эльбе.",
            ));
        }
        Some(id)
    } else {
        None
    };
    let res=sqlx::query("UPDATE payout_policy SET mode=$1,preferred_bank=$2,nominal_account=$3,min_business=$4,min_npd_tochka=$5,min_npd_tbank=$6,revision=revision+1 WHERE singleton AND revision=$7")
    .bind(&f.mode).bind(&f.bank).bind(account).bind(f.min_business*100).bind(f.min_tochka*100).bind(f.min_tbank*100).bind(f.revision).execute(&mut *tx).await?;
    if res.rows_affected() != 1 {
        return Err(bad("Настройки уже изменились. Обновите страницу."));
    }
    if let Some(account)=account {
        if selected.is_empty(){return Err(bad("Выберите хотя бы одного автора для номинальных расчётов."));}
        sqlx::query("DELETE FROM payout_selected_beneficiaries WHERE account_id=$1").bind(account).execute(&mut *tx).await?;
        let rows=sqlx::query("INSERT INTO payout_selected_beneficiaries
            SELECT DISTINCT ON(b.seller_id) b.account_id,b.seller_id,b.bank_reference FROM payout_beneficiaries b
            JOIN seller_profiles sp ON sp.user_id=b.seller_id JOIN users u ON u.id=sp.user_id
            WHERE b.account_id=$1 AND b.seller_id=ANY($2) AND sp.verified_at IS NOT NULL AND sp.selling_state IN ('active','grace_period')
            AND u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized
            AND EXISTS(SELECT FROM seller_agreements a JOIN legal_documents l ON l.id=a.legal_doc_id WHERE a.user_id=u.id AND a.inn=sp.inn
            AND a.legal_type=sp.legal_type AND a.kind='joining_statement' AND l.is_active AND l.doc_type='seller_agency_offer' AND l.effective_from<=now())
            ORDER BY b.seller_id,b.version DESC")
            .bind(account).bind(&selected).execute(&mut *tx).await?;
        if rows.rows_affected()!=selected.len() as u64{return Err(bad("У выбранного автора отсутствует подтверждённый профиль, договор или банковская привязка."));}
    }
    audit(&mut tx,a.user_id,"policy",serde_json::json!({"revision":f.revision+1,"mode":f.mode,"bank":f.bank,"account":account,"selected_sellers":selected,"min_business":f.min_business,"min_npd_tochka":f.min_tochka,"min_npd_tbank":f.min_tbank})).await?;
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
#[derive(Deserialize)]
pub struct Account {
    bank: String,
    bank_id: String,
    contract: String,
}
pub async fn account(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Account>,
) -> Result<Redirect, AppError> {
    owner(a)?;
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    super::elba::lock(&mut tx).await?;
    let settings = sqlx::query_scalar::<_, sqlx::types::Json<crate::services::elba::Settings>>(
        "SELECT config FROM elba_settings FOR SHARE",
    )
    .fetch_optional(&mut *tx)
    .await?
    .filter(|v| !v.test)
    .ok_or_else(|| bad("Подключите организацию и её счета в Эльбе."))?;
    if !matches!(f.bank.as_str(), "tbank" | "tochka")
        || f.contract.trim().is_empty()
        || f.contract.len() > 160
        || f.bank_id == settings.bank_id
        || !settings
            .banks
            .iter()
            .any(|b| b.id == f.bank_id && b.account.len() == 20 && b.bik.len() == 9)
    {
        return Err(bad(
            "Укажите подтверждённый договор и отдельный номинальный счёт организации из Эльбы.",
        ));
    }
    let inserted=sqlx::query("INSERT INTO payout_nominal_accounts(bank,organization,elba_bank_id,contract_reference,registered_by) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
    .bind(f.bank).bind(&settings.organization).bind(f.bank_id).bind(f.contract.trim()).bind(a.user_id).execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 {
        return Err(bad("Счёт уже зарегистрирован."));
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
#[derive(Deserialize)]
pub struct Beneficiary {
    account: Uuid,
    seller: Uuid,
    reference: String,
}
pub async fn beneficiary(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Beneficiary>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    if f.reference.trim().is_empty() || f.reference.len() > 128 {
        return Err(bad("Укажите выданный банком ID бенефициара."));
    }
    let saved=sqlx::query("INSERT INTO payout_beneficiaries(account_id,seller_id,bank_reference) SELECT n.id,sp.user_id,$3 FROM payout_nominal_accounts n,seller_profiles sp WHERE n.id=$1 AND sp.user_id=$2 AND sp.verified_at IS NOT NULL AND sp.legal_type<>'individual_free_only' ON CONFLICT DO NOTHING")
        .bind(f.account).bind(f.seller).bind(f.reference.trim()).execute(&mut *tx).await?;
    if saved.rows_affected() != 1 {
        return Err(bad(
            "Проверьте счёт, реквизиты автора и существующие привязки.",
        ));
    }
    audit(
        &mut tx,
        a.user_id,
        "beneficiary",
        serde_json::json!({"account":f.account,"seller":f.seller}),
    )
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}
pub(super) fn status(code: &str) -> &'static str {
    match code {
        "submitted" => "Передано в банк",
        "canceled" => "Резерв снят",
        "reserved" => "Зарезервировано",
        "awaiting_signature" => "Ждёт подписи",
        "signed" => "Подписано",
        "processing" => "В обработке",
        "unknown" => "Выясняем результат",
        "executed" => "Выплачено",
        "rejected" => "Отклонено",
        "returned" => "Перевод вернулся",
        "exported" => "Передано для ручной оплаты",
        _ => "Требует сверки",
    }
}
#[derive(Deserialize)]
pub struct Trial {
    bank: String,
    rail: String,
    request_id: Uuid,
}
pub async fn trial(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Trial>,
) -> Result<Redirect, AppError> {
    owner(a)?;
    if !matches!(f.bank.as_str(), "tochka" | "tbank")
        || !matches!(f.rail.as_str(), "draft" | "npd" | "file")
    {
        return Err(bad("Неизвестный пробный маршрут."));
    }
    let mut tx = s.db.begin().await?;
    let inserted=sqlx::query("INSERT INTO payout_trials(id,operator_id,bank,rail) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING").bind(f.request_id).bind(a.user_id).bind(f.bank).bind(f.rail).execute(&mut *tx).await?;
    if inserted.rows_affected() == 1 {
        sqlx::query("INSERT INTO payout_trial_items(trial_id,position,amount) VALUES($1,1,85000),($1,2,72500)").bind(f.request_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/payouts#trials"))
}
#[derive(Deserialize)]
pub struct Action {
    event: String,
}
fn transition<'a>(state: &str, rail: &str, event: &'a str) -> Option<&'a str> {
    match (state, rail, event) {
        ("reserved", "file", "exported")
        | ("reserved", "draft" | "npd", "awaiting_signature")
        | ("awaiting_signature", _, "signed")
        | ("signed", _, "processing")
        | ("exported" | "processing", _, "unknown")
        | ("exported" | "unknown" | "processing", _, "executed")
        | (
            "reserved" | "awaiting_signature" | "exported" | "unknown" | "processing",
            _,
            "rejected",
        )
        | ("executed", _, "returned") => Some(event),
        _ => None,
    }
}
pub async fn act(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Path(id): Path<Uuid>,
    Form(f): Form<Action>,
) -> Result<Redirect, AppError> {
    owner(a)?;
    let mut tx = s.db.begin().await?;
    let (state,rail):(String,String)=sqlx::query_as("SELECT i.state,t.rail FROM payout_trial_items i JOIN payout_trials t ON t.id=i.trial_id WHERE i.id=$1 AND t.operator_id=$2 FOR UPDATE OF i").bind(id).bind(a.user_id).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    if state != f.event {
        let next = transition(&state, &rail, &f.event)
            .ok_or_else(|| bad("Эта операция недоступна на текущем этапе."))?;
        sqlx::query("UPDATE payout_trial_items SET state=$2 WHERE id=$1")
            .bind(id)
            .bind(next)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO payout_trial_events(item_id,event) VALUES($1,$2)")
            .bind(id)
            .bind(next)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/payouts#trials"))
}

#[derive(Deserialize)]
pub struct Incoming {
    order: Uuid,
    account_number: String,
    beneficiary: String,
    operation: String,
    value_date: String,
    amount: String,
}

pub async fn credit(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Incoming>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let cents = crate::services::payouts::rubles(&f.amount)
        .ok_or_else(|| bad("Укажите положительную сумму в рублях и копейках."))?;
    valid_date(&f.value_date)?;
    let op = f.operation.trim();
    if op.is_empty() || op.len() > 160 || op.chars().any(char::is_control) {
        return Err(bad("Проверьте номер операции из выписки."));
    }
    let bik:String=sqlx::query_scalar("SELECT billing_snapshot#>>'{bank,bik}' FROM business_orders WHERE order_id=$1")
        .bind(f.order).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Счёт не найден."))?;
    let source=super::payout_treasury::account_digest(&bik,f.account_number.trim())?;
    let matched:Option<Uuid>=sqlx::query_scalar("SELECT r.account_id FROM payout_order_routes r JOIN orders o ON o.id=r.order_id
        JOIN business_orders b USING(order_id) JOIN elba_documents d ON d.order_id=o.id AND d.kind='bill' AND d.status='issued'
        WHERE r.order_id=$1 AND r.mode='nominal' AND r.beneficiary_ref=$2 AND b.billing_snapshot#>>'{bank,account}'=$3
        AND EXISTS(SELECT FROM payout_bank_postings m WHERE m.bank=r.preferred_bank AND m.operation=$6 AND m.document=o.id
         AND m.source_digest=$7 AND m.beneficiary=r.beneficiary_ref AND m.direction='credit' AND m.reverses IS NULL AND m.amount=$4
         AND (m.booked_at AT TIME ZONE 'Europe/Moscow')::date=$5::text::date)
        AND o.total_kopecks=$4 AND NOT b.is_test AND o.provider='bank_invoice' AND o.status IN ('pending','paid')
        AND $5::text::date BETWEEN (o.created_at AT TIME ZONE 'Europe/Moscow')::date AND (now() AT TIME ZONE 'Europe/Moscow')::date FOR UPDATE OF o")
        .bind(f.order).bind(f.beneficiary.trim()).bind(f.account_number.trim()).bind(cents).bind(&f.value_date).bind(op).bind(source).fetch_optional(&mut *tx).await?;
    let account = matched
        .ok_or_else(|| bad("Сумма, счёт, дата или бенефициар не совпали с выставленным счётом."))?;
    let inserted=sqlx::query("INSERT INTO payout_nominal_credits(order_id,account_id,bank_operation,beneficiary_ref,amount,value_date,confirmed_by) VALUES($1,$2,$3,$4,$5,$6::text::date,$7) ON CONFLICT DO NOTHING")
        .bind(f.order).bind(account).bind(op).bind(f.beneficiary.trim()).bind(cents).bind(&f.value_date).bind(a.user_id).execute(&mut *tx).await?;
    let same:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM payout_nominal_credits WHERE order_id=$1 AND account_id=$2 AND bank_operation=$3 AND value_date=$4::text::date AND amount=$5)")
        .bind(f.order).bind(account).bind(op).bind(&f.value_date).bind(cents).fetch_one(&mut *tx).await?;
    if !same {
        return Err(bad(
            "Операция или заказ уже сверены с другой строкой выписки.",
        ));
    }
    if inserted.rows_affected()==1 {
    sqlx::query("UPDATE elba_bank_updates u SET processed=false,revision=revision+1,retry_after=now() FROM elba_documents d
        WHERE d.order_id=$1 AND d.kind='bill' AND u.organization_id=d.organization_id AND u.bill_id=d.provider_id")
        .bind(f.order).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(HOME))
}

pub(super) fn valid_date(value: &str) -> Result<(), AppError> {
    let [y, m, d] = value
        .split('-')
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| bad("Проверьте дату операции."))?;
    let date = y
        .parse::<i32>()
        .ok()
        .zip(
            m.parse::<u8>()
                .ok()
                .and_then(|v| time::Month::try_from(v).ok()),
        )
        .zip(d.parse::<u8>().ok())
        .and_then(|((y, m), d)| time::Date::from_calendar_date(y, m, d).ok())
        .filter(|date| date.to_string() == value);
    if date.is_none() {
        return Err(bad("Проверьте дату операции."));
    }
    Ok(())
}

async fn instructions(
    s: &AppState,
    seller: Option<Uuid>,
) -> Result<Vec<miropencart_templates::InstructionRow>, AppError> {
    let rows:Vec<(String,String,String,String,String,i64,String,String,String,bool,bool)>=sqlx::query_as("SELECT i.id::text,i.order_id::text,u.display_name,i.mode,i.bank,i.amount,i.state,
        coalesce((SELECT coalesce(bank_operation,evidence) FROM payout_instruction_events e WHERE e.instruction_id=i.id AND e.kind='submitted' ORDER BY e.id DESC LIMIT 1),(SELECT outcome FROM payout_bank_results WHERE instruction_id=i.id),''),coalesce((SELECT k.masked_account FROM payout_recipient_versions k JOIN payout_instructions orig ON orig.recipient_version=k.id WHERE orig.id=i.id),''), EXISTS(SELECT FROM payout_exports ex WHERE ex.instruction_id=i.id),
        i.state='reserved' AND (payout_needs_approval(i.id) OR (SELECT sum(s.amount) FROM payout_instruction_status s WHERE s.seller_id=i.seller_id AND s.state='reserved')>=15000000)
        AND NOT EXISTS(SELECT FROM payout_owner_approvals a WHERE a.instruction_id=i.id AND a.business_day=(now() AT TIME ZONE 'Europe/Moscow')::date)
        FROM payout_instruction_status i JOIN users u ON u.id=i.seller_id WHERE ($1::uuid IS NULL OR i.seller_id=$1) ORDER BY i.reserved_at DESC LIMIT 100").bind(seller).fetch_all(&s.db).await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, order, seller, mode, bank, total, state, bank_reference, mask, has_archive, needs_approval)| {
                miropencart_templates::InstructionRow {
                    needs_approval,has_archive,
                    bank_reference,
                    mask,
                    id,
                    order,
                    seller,
                    mode,
                    bank,
                    amount: amount(total),
                    label: status(&state).into(),
                    state,
                }
            },
        )
        .collect())
}

#[derive(Deserialize)]
pub struct Npd {
    seller: Uuid,
}
pub async fn npd(
    State(s): State<AppState>,
    Extension(a): Extension<AdminSession>,
    Form(f): Form<Npd>,
) -> Result<Redirect, AppError> {
    let mut tx = s.db.begin().await?;
    strong(&mut tx, a).await?;
    let inn:String=sqlx::query_scalar("SELECT inn FROM seller_profiles WHERE user_id=$1 AND verified_at IS NOT NULL AND inn IS NOT NULL AND (legal_type='self_employed_npd' OR legal_type='ip' AND tax_regime='npd') FOR UPDATE").bind(f.seller).fetch_optional(&mut *tx).await?.ok_or_else(||bad("Нужен проверенный профиль самозанятого."))?;
    if inn.len()!=12 {return Err(bad("Для НПД нужен ИНН из 12 цифр."));}
    crate::services::commission::validate_inn_checksum(&inn)
        .map_err(|_| bad("Проверьте ИНН автора."))?;
    let queued=sqlx::query("INSERT INTO payout_npd_requests(seller_id,inn,check_date,requested_by,priority) VALUES($1,$2,(now() AT TIME ZONE 'Europe/Moscow')::date,$3,5)
        ON CONFLICT(seller_id,inn,check_date) DO UPDATE SET state='queued',next_attempt=now(),attempts=0,priority=5,
            requested_by=excluded.requested_by,queued_at=now(),reason='',generation=payout_npd_requests.generation+1 WHERE payout_npd_requests.state<>'queued'")
        .bind(f.seller).bind(&inn).bind(a.user_id).execute(&mut *tx).await?;
    if queued.rows_affected()==1 {
        sqlx::query("UPDATE taxpayer_checks SET status='error' WHERE inn=$1 AND check_kind='fns_npd' AND check_date=(now() AT TIME ZONE 'Europe/Moscow')::date").bind(&inn).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/payouts#npd"))
}
