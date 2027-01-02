use axum::{
    Form,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    AdminPaymentsTemplate, CheckoutResultTemplate, CheckoutTemplate, DemoOrderView, Kopecks,
    VolumeDiscountView,
};
use serde::Deserialize;
use sqlx::PgExecutor;
use uuid::Uuid;

use super::{admin::DashboardQuery, auth::require_same_origin, visitor};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::site_flags::{self, DEMO_CHECKOUT, DEMO_RECEIPT},
    state::AppState,
};

#[derive(Deserialize)]
pub struct CheckoutForm {
    pub(super) terms:Option<String>,
    pub(super) displayed_kopecks: Option<i64>,
    pub(super) request_id: Uuid,
    pub(super) quantity: i32,
    #[serde(default)]
    pub(super) promo: String,
    #[serde(default)]
    pub(super) domains: String,
    #[serde(default)]
    pub(super) test_domains: String,
    #[serde(default)]
    pub(super) deferred_activation: Option<String>,
    #[serde(default)]
    pub(super) payment_method: String,
    #[serde(default)]
    pub(super) company_name: String,
    #[serde(default)]
    pub(super) company_inn: String,
    #[serde(default)]
    pub(super) company_kpp: String,
    #[serde(default)]
    pub(super) company_address: String,
}

#[derive(sqlx::FromRow)]
struct CheckoutModule {
    id: Uuid,
    title: String,
    price_kopecks: i64,
}

async fn get_module(db: impl PgExecutor<'_>, slug: &str) -> Result<CheckoutModule, AppError> {
    sqlx::query_as(
        "SELECT id, title, price_kopecks FROM modules
         WHERE slug = $1 AND status = 'published' AND is_demo AND NOT is_free",
    )
    .bind(slug)
    .fetch_optional(db)
    .await?
    .ok_or(AppError::NotFound)
}

pub async fn checkout(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let module = match get_module(&state.db, &slug).await {
        Ok(module) => module,
        Err(AppError::NotFound) => return super::cloud_checkout::checkout(state,lang,slug,headers,None).await,
        Err(err) => return Err(err),
    };
    let (demo_enabled, discounts) = tokio::try_join!(
        site_flags::enabled(&state.db, DEMO_CHECKOUT),
        sqlx::query_as::<_, (i32, i16)>(
            "SELECT min_qty, discount_percent FROM module_volume_discounts
             WHERE module_id=$1 ORDER BY min_qty",
        )
        .bind(module.id)
        .fetch_all(&state.db),
    )?;
    if !demo_enabled {
        return Ok(visitor::no_store((
            StatusCode::SERVICE_UNAVAILABLE,
            "Тестовое оформление отключено.",
        )));
    }
    let request_id = Uuid::new_v4();

    Ok(visitor::no_store(HtmlTemplate(CheckoutTemplate {
        terms:Default::default(),
        basket: None,
        single_card:false,
        lang,
        slug,
        title: module.title,
        unit_price: Kopecks(module.price_kopecks),
        discounts: discounts
            .into_iter()
            .map(|(min_qty, discount_percent)| VolumeDiscountView {
                min_qty,
                discount_percent,
            })
            .collect(),
        request_id: request_id.to_string(),
        demo: true, test: true, needs_domain: false, needs_test_domain: false, allow_deferred_domains: false, verified_email: true, receipt_email: String::new(), smoke: false, card:false, company_card:false, bank:false,
    })))
}

pub async fn submit(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CheckoutForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    if !(1..=100).contains(&form.quantity) {
        return Err(AppError::BadRequest(
            "Введите количество от 1 до 100".into(),
        ));
    }
    match get_module(&state.db, &slug).await {
        Ok(_) => {},
        Err(AppError::NotFound) => return super::cloud_checkout::submit(state,slug,headers,form).await,
        Err(err) => return Err(err),
    }
    if !site_flags::enabled(&state.db, DEMO_CHECKOUT).await? {
        return Ok(visitor::no_store((
            StatusCode::SERVICE_UNAVAILABLE,
            "Тестовое оформление отключено.",
        )));
    }
    let actor = visitor::get_or_create(&state, &headers).await?;
    let mut tx = state.db.begin().await?;
    let flags: Vec<(String, bool)> = sqlx::query_as(
        "SELECT key, value = 'true'::jsonb FROM site_settings
         WHERE key = ANY($1) ORDER BY key FOR SHARE",
    )
    .bind([DEMO_CHECKOUT, DEMO_RECEIPT])
    .fetch_all(&mut *tx)
    .await?;
    if !flags
        .iter()
        .any(|(key, value)| key == DEMO_CHECKOUT && *value)
    {
        return Ok(visitor::no_store((
            StatusCode::SERVICE_UNAVAILABLE,
            "Тестовое оформление отключено.",
        )));
    }
    let receipt_enabled = flags
        .iter()
        .any(|(key, value)| key == DEMO_RECEIPT && *value);
    let module = get_module(&mut *tx, &slug).await?;
    let discount: i16 = sqlx::query_scalar(
        "SELECT discount_percent FROM module_volume_discounts
         WHERE module_id = $1 AND min_qty <= $2 ORDER BY min_qty DESC LIMIT 1",
    )
    .bind(module.id)
    .bind(form.quantity)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or(0);
    let subtotal = i128::from(module.price_kopecks) * i128::from(form.quantity);
    let total = i64::try_from(subtotal - (subtotal * i128::from(discount) / 100))
        .map_err(|_| AppError::BadRequest("Сумма заказа слишком велика".into()))?;
    sqlx::query(
        "INSERT INTO demo_orders
         (id,buyer_id,module_id,module_title,quantity,unit_price_kopecks,discount_percent,total_kopecks,show_receipt)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (id) DO NOTHING",
    )
    .bind(form.request_id)
    .bind(actor.id)
    .bind(module.id)
    .bind(module.title)
    .bind(form.quantity)
    .bind(module.price_kopecks)
    .bind(discount)
    .bind(total)
    .bind(receipt_enabled)
    .execute(&mut *tx)
    .await?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM demo_orders WHERE id=$1 AND buyer_id=$2 AND module_id=$3)",
    )
    .bind(form.request_id)
    .bind(actor.id)
    .bind(module.id)
    .fetch_one(&mut *tx)
    .await?;
    if !owned {
        return Err(AppError::BadRequest(
            "Обновите страницу оформления и повторите попытку".into(),
        ));
    }
    tx.commit().await?;
    actor.respond(Redirect::to(&format!("/checkout/demo/{}", form.request_id)))
}

#[derive(sqlx::FromRow)]
struct DemoOrder {
    id: Uuid,
    module_title: String,
    quantity: i32,
    unit_price_kopecks: i64,
    discount_percent: i16,
    total_kopecks: i64,
    show_receipt: bool,
    created: String,
}

impl From<DemoOrder> for DemoOrderView {
    fn from(row: DemoOrder) -> Self {
        Self {
            id: row.id.to_string(),
            title: row.module_title,
            quantity: row.quantity,
            unit_price: Kopecks(row.unit_price_kopecks),
            discount: row.discount_percent,
            total: Kopecks(row.total_kopecks),
            show_receipt: row.show_receipt,
            created: row.created,
        }
    }
}

pub async fn result(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let buyer = visitor::current(&state, &headers)
        .await?
        .ok_or(AppError::NotFound)?;
    let order: DemoOrder =
        sqlx::query_as("SELECT id, module_title, quantity, unit_price_kopecks,
                       discount_percent, total_kopecks, show_receipt,
                       to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created
                       FROM demo_orders WHERE id=$1 AND buyer_id=$2")
            .bind(id)
            .bind(buyer)
            .fetch_optional(&state.db)
            .await?
            .ok_or(AppError::NotFound)?;
    Ok(visitor::no_store(HtmlTemplate(CheckoutResultTemplate {
        lang,
        order: order.into(),
    })))
}

pub async fn settings(
    Extension(actor):Extension<super::auth::AdminSession>,
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Query(query): Query<DashboardQuery>,
) -> Result<impl IntoResponse, AppError> {
    let available = super::cloud_checkout::available(&state);
    let cloud_checks = super::cloud_checkout::cloud_checks(&state);
    let policy=super::sales::load(&state,&state.db,false).await?;
    let orders_fut = async {
        sqlx::query_as::<_, DemoOrder>(
            "SELECT id, module_title, quantity, unit_price_kopecks,
             discount_percent, total_kopecks, show_receipt,
             to_char(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI') AS created
             FROM demo_orders ORDER BY created_at DESC LIMIT 30",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let cloud_stats_fut = async {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*), count(*) FILTER(WHERE NOT p.is_test AND
                    o.fiscal_receipt_status IN ('submitted','refund_submitted'))
             FROM cloudpayments_orders p JOIN orders o ON o.id=p.order_id",
        )
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)
    };
    let last_receipts_fut = async {
        sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT to_char(max(r.received_at) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),
                    to_char(max(r.confirmed_at) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
             FROM cloudkassir_receipts r JOIN cloudpayments_orders p ON p.order_id=r.order_id
             WHERE p.is_test=$1 AND p.fiscal_source=coalesce((SELECT mode FROM mspos_control WHERE mode NOT IN ('pause','configured')),$2)
               AND (p.terminal_public_id IS NULL OR p.terminal_public_id=$3)",
        )
        .bind(state.config.cloudpayments_mode == "test")
        .bind(&state.config.cloudpayments_fiscal_mode)
        .bind(&state.config.cloudpayments_public_id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)
    };
    let pending_orders_fut = async {
        sqlx::query_as::<_, (Uuid, String, i64)>(
            "SELECT o.id,m.title,o.total_kopecks FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
             JOIN order_items i ON i.order_id=o.id JOIN modules m ON m.id=i.module_id
             WHERE NOT p.is_test AND o.paid_at < now()-interval '10 minutes'
               AND o.fiscal_receipt_status IN ('submitted','refund_submitted')
             ORDER BY o.paid_at ASC LIMIT 20",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let routes_fut = async {
        sqlx::query_as::<_, (String, bool, bool, i16, i64)>(
            "SELECT provider,cards,sbp,priority,revision FROM acquiring_routes ORDER BY priority,provider",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let trials_fut = async {
        sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT provider,method,result,to_char(checked_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI') FROM acquiring_trials ORDER BY id DESC LIMIT 10",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let bank_events_fut = async {
        sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT stream,kind,operation,to_char(received_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI') FROM bank_webhook_receipts ORDER BY id DESC LIMIT 20",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)
    };
    let checkout_enabled_fut = async {
        site_flags::enabled(&state.db, DEMO_CHECKOUT)
            .await
            .map_err(AppError::from)
    };
    let receipt_enabled_fut = async {
        site_flags::enabled(&state.db, DEMO_RECEIPT)
            .await
            .map_err(AppError::from)
    };

    let (
        orders,
        (cloud_orders, pending_receipts),
        (last_notice, last_receipt),
        pending_orders,
        routes,
        trials,
        bank_events,
        checkout_enabled,
        receipt_enabled,
    ) = tokio::try_join!(
        orders_fut,
        cloud_stats_fut,
        last_receipts_fut,
        pending_orders_fut,
        routes_fut,
        trials_fut,
        bank_events_fut,
        checkout_enabled_fut,
        receipt_enabled_fut,
    )?;

    let cloud_mode = if available {
        if state.config.cloudpayments_mode == "test" {
            "Тестовый терминал настроен"
        } else {
            "Боевой терминал настроен"
        }
    } else {
        "Выключен"
    };
    let control=sqlx::query_as::<_,(String,i64,bool,String,i64,i64)>("SELECT mode,revision,coalesce(alive_until>now() AND terminal=$1,false),
        coalesce(to_char(last_contact AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI:SS'),'нет связи'),
        (SELECT count(*) FROM mspos_jobs WHERE ofd_at IS NULL),
        (SELECT count(*) FROM mspos_jobs WHERE delivery='site' AND ofd_at IS NOT NULL AND emailed IS NULL)
        FROM mspos_control").bind(&state.config.cloudpayments_public_id).fetch_one(&state.db).await?;
    let mspos_verified = super::mspos::allowed(&state);
    let checks_ready=super::mspos::ready(&state,"cloud_checks",false);
    let kassir_ready=super::mspos::ready(&state,"cloud_kassir_own_kkt",false);
    let selected=if control.0=="configured" {&state.config.cloudpayments_fiscal_mode} else {&control.0};
    let fiscal_mode=super::mspos::label(selected);
    let history=sqlx::query_as::<_,(i64,String,String)>("SELECT revision,to_char(created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI:SS'),mode FROM mspos_audit ORDER BY revision DESC LIMIT 10")
        .fetch_all(&state.db).await?.into_iter().map(|(r,t,m)|(r,t,super::mspos::label(&m))).collect();
    let cards = routes.iter().any(|(provider, enabled, ..)| provider == "cloudpayments" && *enabled);
    let pinned = std::env::var("MSPOS_ONLY_TERMINAL").as_deref()
        == Ok(state.config.cloudpayments_public_id.as_str());
    let active = if control.0 == "configured" && pinned { "configured" } else { selected.as_str() };
    let (catalog,direct,ip,ooo,ready_npd)=super::cloud_checkout::catalog_status(&state).await?;
    let agent=ip||ooo||ready_npd;
    let (profiles_ip,profiles_ooo,profiles_npd):(i64,i64,i64)=sqlx::query_as("SELECT count(*) FILTER(WHERE legal_type='ip' AND tax_regime<>'npd'),count(*) FILTER(WHERE legal_type='ooo'),count(*) FILTER(WHERE tax_regime='npd') FROM seller_profiles WHERE verified_at IS NOT NULL AND selling_state='active'").fetch_one(&state.db).await?;
    let reconciled=super::sales::reconciliation(&state.db).await?;
    let agent_device=super::sales::agent_device(&state.db).await?;
    let sales_log=sqlx::query_as::<_,(i64,String,String,bool,bool,bool,bool,bool)>("SELECT revision,to_char(changed_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),scope,own,ip,ooo,npd,shared_npd FROM card_sales_history ORDER BY revision DESC LIMIT 10").fetch_all(&state.db).await?;
    let stopped = "Новые оплаты недоступны";
    let (payment_status, cloud_issue, accepting) = if policy.scope=="off" && state.config.cloudpayments_mode=="live"{(stopped,"Приём карт на основном терминале выключен владельцем.",false)} else if control.0 == "pause" {
        ("Приём оплат приостановлен", "Чтобы возобновить приём оплат, выберите доступную кассу ниже.", false)
    } else if !available {
        (stopped, "Терминал CloudPayments не настроен.", false)
    } else if !cards {
        (stopped, "Оплата картой отключена в разделе «Провайдеры оплаты».", false)
    } else if state.config.cloudpayments_mode == "test" {
        ("Тестовый режим", "Реальные оплаты отключены.", false)
    } else if !super::mspos::ready(&state, active, control.2) {
        (stopped, if active=="mspos" {"MSPOS-K не подтвердила готовность. После восстановления связи обновите статус."}
            else {"Проверьте настройки выбранной кассы и терминала."}, false)
    } else if policy.scope == "smoke" {
        if !cloud_checks || state.config.cloudpayments_smoke_module.is_empty()
            || (state.config.cloudpayments_smoke_buyer.is_none() && state.config.cloudpayments_smoke_email.is_empty()) {
            (stopped, "Для закрытой покупки нужны настройки модуля, покупателя и терминала.", false)
        } else if super::cloud_checkout::smoke_order(&state.db, &state).await?.is_some() {
            ("Закрытый заказ уже создан", "Новые заказы недоступны. Проверьте статус существующего заказа.", false)
        } else {
            ("Оплаты включены · закрытая проверка", "Только одна покупка за 20 ₽ для выбранного покупателя. Публичные продажи отключены.", true)
        }
    } else if policy.scope != "public" || !(direct && policy.own || ip && policy.ip || ooo && policy.ooo || ready_npd && policy.shared_npd) {
        (stopped, "Публичные продажи пока не допущены.", false)
    } else {
        ("Оплаты включены", "Покупатели могут оплатить модули, допущенные к продаже.", true)
    };
    let selected_route=active.to_owned();
    let route_revision = routes.first().map_or(0, |row| row.4);
    let display=sqlx::query_as::<_,(i64,bool)>("SELECT revision,embedded FROM cp_checkout_display ORDER BY revision DESC LIMIT 1")
        .fetch_optional(&state.db).await?.unwrap_or_default();
    Ok(HtmlTemplate(AdminPaymentsTemplate {
        sales:(policy.revision,policy.scope,policy.own,policy.ip,policy.npd,policy.ooo),
        author_categories:[("ip","ИП",ip,policy.ip,profiles_ip),("ooo","ООО",ooo,policy.ooo,profiles_ooo),("shared_npd","Самозанятые",ready_npd,policy.shared_npd,profiles_npd)],reconciled,agent_device,local_agent:active=="mspos",
        sales_log,catalog,direct,agent,npd_ready:super::npd::card_ready(&state),
        sales_edit:actor.fresh && actor.user_id==super::admin_access::OWNER,
        display,
        trials,
        route_revision,
        acquiring: routes.into_iter().map(|(p, c, s, n, _)| (p, c, s, n)).collect(),
        bank_events,
        lang,
        checkout_enabled,
        receipt_enabled,
        orders: orders.into_iter().map(Into::into).collect(),
        cloud_mode,
        cloud_terminal: state.config.cloudpayments_public_id.clone(),
        last_notice,
        fiscal_mode, payment_status, accepting, selected_route,
        checks_ready, kassir_ready, history, mspos_verified, mspos_allowed:control.2 && mspos_verified,
        control,
        cloud_issue,
        last_receipt,
        pending_orders: pending_orders
            .into_iter()
            .map(|(id, title, total)| (id.to_string(), title, Kopecks(total)))
            .collect(),
        cloud_orders,
        pending_receipts,
        saved: query.saved,
    }))
}

#[derive(Deserialize)]
pub struct SettingsForm {
    checkout_enabled: Option<String>,
    receipt_enabled: Option<String>,
}

pub async fn save(
    State(state): State<AppState>,
    Form(form): Form<SettingsForm>,
) -> Result<Redirect, AppError> {
    site_flags::save(
        &state.db,
        &[
            (DEMO_CHECKOUT, form.checkout_enabled.is_some()),
            (DEMO_RECEIPT, form.receipt_enabled.is_some()),
        ],
    )
    .await?;
    Ok(Redirect::to("/admin/payments?saved=true"))
}

pub async fn webhook_unavailable() -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

#[derive(Deserialize)]
pub struct AcquiringChoice {
    revision:i64, primary:String, cloudpayments_card:Option<String>,
    tochka_card:Option<String>,tochka_sbp:Option<String>,tbank_card:Option<String>,tbank_sbp:Option<String>,
}

pub async fn acquiring(State(state):State<AppState>,Extension(actor):Extension<super::auth::AdminSession>,
    headers:HeaderMap,Form(f):Form<AcquiringChoice>)->Result<Redirect,AppError>{
    require_same_origin(&state,&headers)?;
    if actor.user_id!=super::admin_access::OWNER || !actor.fresh {return Err(AppError::Forbidden);}
    let mut rows=[
        ("cloudpayments",f.cloudpayments_card.is_some(),false),
        ("tochka",f.tochka_card.is_some(),f.tochka_sbp.is_some()),
        ("tbank",f.tbank_card.is_some(),f.tbank_sbp.is_some())
    ];
    if !rows.iter().any(|r| r.0==f.primary){return Err(AppError::BadRequest("Выберите провайдера.".into()));}
    rows.sort_by_key(|r|r.0!=f.primary);
    let mut tx=state.db.begin().await?;
    sqlx::query("SELECT provider FROM acquiring_routes ORDER BY provider FOR UPDATE").execute(&mut *tx).await?;
    for (i,(provider,card,sbp)) in rows.into_iter().enumerate(){
        let changed=sqlx::query("UPDATE acquiring_routes SET cards=$2,sbp=$3,priority=$4,revision=revision+1 WHERE provider=$1 AND revision=$5")
            .bind(provider).bind(card).bind(sbp).bind((i+1) as i16).bind(f.revision).execute(&mut *tx).await?;
        if changed.rows_affected()!=1{return Err(AppError::EditConflict);}
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/payments?saved=true#acquiring"))
}

#[derive(serde::Deserialize)]
pub struct DisplayChoice {
    revision:i64,
    display:String,
}

pub async fn display(State(s):State<AppState>, Extension(actor):Extension<super::auth::AdminSession>,
    headers:HeaderMap,Form(f):Form<DisplayChoice>)->Result<Redirect,AppError>{
    super::auth::require_same_origin(&s,&headers)?;
    let mut tx=super::admin_access::management(&s,actor).await?;
    let embedded=match f.display.as_str(){
        "hosted"=>false,
        "widget"=>true,
        _=>return Err(AppError::BadRequest("Выберите способ открытия оплаты.".into())),
    };
    let written=sqlx::query("INSERT INTO cp_checkout_display(revision,embedded,actor)
        SELECT $1::bigint+1,$2,$3 WHERE $1=coalesce((SELECT max(revision) FROM cp_checkout_display),0)
        ON CONFLICT DO NOTHING").bind(f.revision).bind(embedded).bind(actor.user_id).execute(&mut *tx).await?;
    if written.rows_affected()!=1 {
        return Err(AppError::BadRequest("Настройка изменилась. Обновите страницу.".into()))
    }
    tx.commit().await?;
    Ok(Redirect::to("/admin/payments#payment-display"))
}
