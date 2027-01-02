use std::collections::BTreeSet;

use axum::{
    Json,
    body::Bytes,
    extract::{
        Extension, Path, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use miropencart_templates::{CheckoutTemplate, CloudOrderCardBlockTemplate, CloudOrderTemplate, InvoiceDetails, Kopecks, VolumeDiscountView};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{auth::require_same_origin, customer, visitor};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{
        chat_hub::{OrderEvent, WS_PING_INTERVAL, WS_PONG_TIMEOUT},
        elba, pricing,
    },
    state::AppState,
};

const CLOSED_TEST_PRICE: i64 = 2_000;

pub(super) fn cloud_checks(state: &AppState) -> bool {
    state.config.cloudpayments_fiscal_mode == "cloud_checks"
}

pub(super) async fn live_receipt_seen(state: &AppState) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM cloudpayments_orders p JOIN cloudkassir_receipts r ON r.order_id=p.order_id
         WHERE p.smoke AND NOT p.is_test AND p.terminal_public_id=$1
           AND r.kind='Income' AND r.source='cloud_checks' AND r.confirmed_at IS NOT NULL)",
    )
    .bind(&state.config.cloudpayments_public_id)
    .fetch_one(&state.db)
    .await
}

async fn cloud_cards_enabled(conn: impl sqlx::PgExecutor<'_>) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT cards FROM acquiring_routes WHERE provider='cloudpayments'").fetch_one(conn).await
}

async fn public_card(state: &AppState, product: &Product) -> Result<bool, AppError> {
    if state.config.cloudpayments_mode!="test" {
        let p=super::sales::load(state,&state.db,false).await?;
        if !p.permits(false,product.direct_seller,false) || !product.direct_seller && !p.seller_enabled(product.category.as_deref()){return Ok(false)}
    }
    eligible(state,product).await
}

pub(crate) async fn local_supplier(db: impl sqlx::PgExecutor<'_>,seller:Uuid)->sqlx::Result<Option<(String,String,String)>>{
    let row:Option<(String,String,String)>=sqlx::query_as("SELECT sp.legal_name,sp.inn,u.seller_phone FROM seller_profiles sp
       JOIN users u ON u.id=sp.user_id JOIN marketplace_seller_fiscal f ON f.seller_id=u.id AND f.is_agent_sale
       WHERE sp.user_id=$1 AND ((sp.tax_regime='usn_no_vat' AND sp.legal_type IN ('ip','ooo')) OR
         (sp.tax_regime='npd' AND sp.legal_type IN ('ip','self_employed_npd') AND sp.npd_own_work_confirmed_at IS NOT NULL AND commerce_allowed(sp.user_id,0)))
       AND sp.verified_at IS NOT NULL AND sp.payout_state='ready' AND sp.selling_state='active'
       AND f.vat_code IS NULL AND u.seller_phone IS NOT NULL AND sp.legal_name IS NOT NULL
       AND NOT EXISTS(SELECT FROM seller_tax_schedules WHERE seller_id=$1 AND valid_during @> now() AND vat_code IS NOT NULL)")
       .bind(seller).fetch_optional(db).await?;
    Ok(row.filter(|(name,inn,phone)| !name.trim().is_empty() && name.chars().count()<=96
       && name.chars().all(|c|matches!(c,' '..='~'|'А'..='я'|'ё'|'Ё'|'№'|'«'|'»'|'–'|'—'))
       && crate::services::commission::validate_inn_checksum(inn).is_ok() && inn!="2900000310"
       && phone.len()==12 && phone.starts_with("+7") && phone[2..].bytes().all(|b|b.is_ascii_digit())))
}

fn valid_item(title:&str)->bool{
 !title.trim().is_empty() && format!("Право использования модуля «{title}»").chars().count()<=128
 && title.chars().all(|c|matches!(c,' '..='~'|'А'..='я'|'ё'|'Ё'|'№'|'–'|'—'))
}

fn valid_contact(email:&str)->bool{
 let Some((user,domain))=email.split_once('@') else{return false};
 let Some((host,zone))=domain.rsplit_once('.') else{return false};
 email.len()<=64 && !user.is_empty() && !host.is_empty() && zone.len()>=2
 && user.bytes().all(|c|c.is_ascii_alphanumeric() || b"._%+-".contains(&c))
 && host.bytes().all(|c|c.is_ascii_alphanumeric() || b".-".contains(&c))
 && zone.bytes().all(|c|c.is_ascii_alphabetic())
}

pub(super) async fn catalog_status(state:&AppState)->Result<(Vec<(String,String)>,bool,bool,bool,bool),AppError>{
 let query=format!("{PRODUCT_SQL} WHERE status='published' AND NOT is_free AND NOT is_demo AND price_kopecks>0 ORDER BY title,id LIMIT 101");
 let products:Vec<Product>=sqlx::query_as(sqlx::AssertSqlSafe(query)).fetch_all(&state.db).await?;
 let mut rows=Vec::new();
 let (mut direct,mut ip,mut ooo,mut npd)=(false,false,false,false);
 let overflow=products.len()>100;
 for p in products.into_iter().take(100){
 let mut issues=Vec::new();
 if p.activation_sku.as_deref()==Some("batch_edit_sapsan") && p.current_version=="2.2.0" {issues.push("Нужна проверка совместимости установщика")}
 if !p.checkout_ready {issues.push("Нет допуска к продаже")}
 if !p.direct_seller && !p.seller_npd && p.category.is_none(){issues.push("Проверьте статус, реквизиты, агентскую схему и выплаты автора")}
 if p.seller_npd && p.category.is_none(){issues.push("Подтвердите НПД, авторство и реквизиты продавца")}
 if !activation_ready(state,&p,false){issues.push(if p.activation_sku.is_some(){"Не подключён сервис выдачи ключей"}else{"Не задан код лицензии"})}
 if issues.is_empty(){
 if !eligible(state,&p).await? {issues.push("Проверьте кассу, условия продажи и договор")}
 else if !super::downloads::verify_current_release(state,p.id).await?{issues.push("Не прошла проверка архива")}
 else {direct|=p.direct_seller;ip|=!p.direct_seller && p.category.as_deref()==Some("ip");ooo|=!p.direct_seller && p.category.as_deref()==Some("ooo");npd|=p.seller_npd;issues.push("Готов к продаже")}
 }
 let name=if let Some(sku)=p.activation_sku{format!("{} · {} · {}",p.title,p.current_version,sku)}else{p.title};
 rows.push((name,issues.join(" · ")));
 }
 if overflow{rows.push(("Показаны первые 100 модулей".into(),"Проверьте полный каталог перед открытием".into()));return Ok((rows,false,false,false,false))}
 Ok((rows,direct,ip,ooo,npd))
}

async fn eligible(state:&AppState,product:&Product)->Result<bool,AppError>{
    if !product.direct_seller && state.config.cloudpayments_mode!="test"
        && crate::services::payouts::route(&state.db,product.seller_id,false).await?.mode=="nominal" {
        return Ok(false);
    }
    if !available(state) || !cloud_cards_enabled(&state.db).await? {
        return Ok(false);
    }
    if state.config.cloudpayments_mode == "test" {
        return Ok(state.config.cloudpayments_test_buyer.is_none() && state.config.primary_origin.scheme()!="https");
    }

    if !product.direct_seller && (product.category.is_none() || !super::sales::reconciliation(&state.db).await?
        || crate::services::esignature::seller_agreement(&state.db,product.seller_id,false).await?.is_none()) {return Ok(false);}
    if product.activation_sku.as_deref()==Some("batch_edit_sapsan") && product.current_version=="2.2.0" {return Ok(false)}
    if !product.checkout_ready || !activation_ready(state, product, false) {
        return Ok(false);
    }
    let selected:String=sqlx::query_scalar("SELECT mode FROM mspos_control").fetch_one(&state.db).await?;
    let route=if selected=="configured"{state.config.cloudpayments_fiscal_mode.as_str()}else{&selected};
    if product.seller_npd && (route!="mspos" || product.direct_seller || product.category.as_deref()!=Some("npd")
        || !sqlx::query_scalar::<_,bool>("SELECT commerce_allowed($1,$2)").bind(product.seller_id).bind(product.price_kopecks).fetch_one(&state.db).await?) {return Ok(false)}
    match route {
        "mspos" => {
            let cfg=elba::load_fiscal_config(&state.db).await?;
            let seller_ok=if product.direct_seller {cfg.direct_vat_code.is_none()} else {
                super::sales::agent_device(&state.db).await? && local_supplier(&state.db,product.seller_id).await?.is_some()
            };
            Ok(seller_ok && valid_item(&product.title.replace('‑',"-")) && product.price_kopecks<=100000000
               && cfg.kkt_taxation_system==1 && super::mspos::allowed(state)
               && super::sales::catalog(state,&state.db).await?)
        },
        "cloud_checks" => Ok(product.direct_full_payment()

            && live_receipt_seen(state).await?),
        "cloud_kassir_own_kkt" => Ok(secret_ready(&state.config.cloudkassir_api_secret)
            && (product.direct_seller || crate::services::esignature::seller_agreement(&state.db, product.seller_id, false).await?.is_some())),
        _ => Ok(false),
    }
}

fn private_sandbox_card(state: &AppState, buyer: Uuid) -> bool {
    available(state) && state.config.cloudpayments_mode=="test" && state.config.cloudpayments_test_buyer==Some(buyer)
}

fn closed_test_card(state: &AppState, product: &Product, slug: &str, buyer: &customer::Customer) -> bool {
    available(state) && cloud_checks(state) && state.config.cloudpayments_mode == "live"
        && product.direct_full_payment() && smoke_target(state,slug,buyer)
}

fn company_cards_allowed(state: &AppState) -> bool {
    !cloud_checks(state) || state.config.cloudpayments_company_card
}

fn secret_ready(secret: &str) -> bool {
    !secret.is_empty() && !secret.contains("replace_me")
}

pub fn available(state: &AppState) -> bool {
    matches!(state.config.cloudpayments_mode.as_str(), "test" | "live")
        && !state.config.cloudpayments_public_id.is_empty()
        && !state.config.cloudpayments_public_id.contains("replace_me")
        && !state.config.cloudpayments_api_secret.is_empty()
        && !state.config.cloudpayments_api_secret.contains("replace_me")
        && (state.config.cloudpayments_mode == "test"
            || state.config.primary_origin.scheme() == "https")
}

#[derive(sqlx::FromRow)]
struct Product {
    update_months:i16,
    support_months:i16,
    cover_url:Option<String>,
    current_version:String,
    id: Uuid,
    seller_id: Uuid,
    category_id: Uuid,
    title: String,
    price_kopecks: i64,
    activation_sku: Option<String>,
    checkout_ready: bool,
    protection_type: String,
    domain_policy: String,
    builtin_license: bool,
    allow_subdomains: bool,
    allow_deferred_domains: bool,
    collect_domains: bool,
    test_copy: bool,
    direct_seller: bool,
    seller_npd: bool,
    category: Option<String>,
    staff_fee_bps: Option<i16>,
    custom_commission_bps: Option<i16>,
}

impl Product {
    fn direct_full_payment(&self) -> bool {
        self.direct_seller && self.protection_type == "none" && self.activation_sku.is_none()
    }

    fn requires_domains(&self) -> bool {
        self.activation_sku.is_some()
            || self.collect_domains
            || self.protection_type != "none"
            || self.builtin_license
            || matches!(self.domain_policy.as_str(),"required_at_checkout"|"optional_after_purchase")
    }

    fn supports_test_domains(&self) -> bool {
        self.test_copy && self.requires_domains() && self.domain_policy != "main_only"
    }
}

const PRODUCT_SQL:&str = "SELECT coalesce(update_months,0::smallint) AS update_months,support_months,cover_url,current_version,id,seller_id,category_id,title,price_kopecks,activation_sku,checkout_ready,protection_type,
        coalesce(domain_policy, CASE WHEN protection_type <> 'none' THEN 'main_and_test' ELSE 'none' END) AS domain_policy,
        licensing_mode='builtin_ed25519' AS builtin_license, allow_subdomains,
        (licensing_mode='builtin_ed25519' AND activation_sku IS NULL AND (allow_deferred_domains OR domain_policy='optional_after_purchase')) AS allow_deferred_domains,
        coalesce((SELECT collect_domains FROM seller_module_integrations WHERE module_id=modules.id),false) AS collect_domains,
        test_copy,
        (SELECT staff_fee_bps FROM users WHERE id=modules.seller_id) AS staff_fee_bps,
        modules.custom_commission_bps,
        EXISTS(SELECT FROM seller_profiles sp WHERE sp.user_id=modules.seller_id
          AND (sp.tax_regime='npd' OR sp.legal_type='self_employed_npd')) AS seller_npd,
        (SELECT CASE WHEN sp.tax_regime='npd' THEN 'npd' ELSE sp.legal_type END FROM seller_profiles sp JOIN users u ON u.id=sp.user_id
         JOIN marketplace_seller_fiscal f ON f.seller_id=sp.user_id
         WHERE sp.user_id=modules.seller_id AND ((sp.legal_type IN ('ip','ooo') AND sp.tax_regime NOT IN ('npd','none'))
          OR (sp.legal_type IN ('ip','self_employed_npd') AND sp.tax_regime='npd' AND sp.npd_own_work_confirmed_at IS NOT NULL))
         AND sp.verified_at IS NOT NULL AND sp.payout_state='ready' AND f.is_agent_sale
         AND sp.selling_state IN ('active','grace_period') AND length(trim(sp.legal_name))>0
         AND length(trim(u.seller_phone))>0) AS category,
        EXISTS(
            SELECT 1
            FROM users u
            LEFT JOIN marketplace_seller_fiscal f ON f.seller_id = u.id
            LEFT JOIN seller_profiles sp ON sp.user_id = u.id
            CROSS JOIN LATERAL (
                SELECT coalesce((SELECT issuer_inn FROM platform_fiscal_config WHERE singleton), '2900000310') AS inn
            ) cfg
            WHERE u.id = modules.seller_id
              AND coalesce(sp.inn, u.seller_inn) = cfg.inn
              AND NOT coalesce(f.is_agent_sale, false)
        ) AS direct_seller
        FROM modules";
async fn get_product(
    conn: impl sqlx::PgExecutor<'_>,
    slug: &str,
    lock: bool,
    allow_draft: bool,
) -> Result<Product, AppError> {
    let source = format!("{PRODUCT_SQL}         WHERE slug=$1 AND (status='published' OR ($2 AND status='draft')) AND NOT is_free AND NOT is_demo AND price_kopecks>0");
    let query = if lock {
        format!("{source} AND (download_source <> 'local_archive' OR EXISTS (
            SELECT FROM module_releases r WHERE r.module_id=modules.id AND r.version=modules.current_version
            AND r.release_status='approved' AND r.security_scan_status IN ('clean','warning')
        )) FOR UPDATE")
    } else {
        source.to_owned()
    };
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(slug).bind(allow_draft)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)?)
}

async fn business(state:&AppState, product:&Product)->Result<Option<(elba::Settings,elba::Billing)>,AppError>{
    let Some(mut settings)=elba::checkout_settings(state).await? else {return Ok(None)};
    let ready=product.checkout_ready || settings.test;
    let Some(mut profile)=elba::billing_profile(&state.db,product.id,&settings).await? else {return Ok(None)};
    if !product.direct_seller && !settings.test && !crate::services::payouts::route(&state.db,product.seller_id,false).await?.invoice(&mut settings,&mut profile) {return Ok(None);}
    Ok((ready && activation_ready(state,product,settings.test)).then_some((settings,profile)))
}

fn activation_ready(state:&AppState, product:&Product, test:bool)->bool {
    test || match product.activation_sku.as_deref(){
        Some(sku)=>crate::services::marketplace_activation::can_deliver(state,sku),
        None=>product.protection_type=="none"
    }
}

pub(crate) async fn accepts_purchase(state:&AppState, slug:&str)->Result<bool,AppError>{
    let product=match get_product(&state.db,slug,false,false).await {
        Ok(product)=>product,Err(AppError::NotFound)=>return Ok(false),Err(error)=>return Err(error),
    };
    if product.seller_npd { return public_card(state,&product).await; }
    let card=public_card(state,&product).await?;
    Ok(card || business(state,&product).await?.is_some_and(|(s,_)|s.can_invoice()))
}

pub async fn checkout(
    state: AppState,
    lang: String,
    slug: String,
    headers: HeaderMap,
    basket: Option<miropencart_templates::Basket>,
) -> Result<Response, AppError> {
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(visitor::no_store(Redirect::to(&format!("/auth/login?next=/checkout/{slug}"))));
    };
    let policy=super::sales::load(&state,&state.db,false).await?;
    let allow_draft = policy.scope=="smoke" && smoke_target(&state, &slug, &buyer);
    let product = get_product(&state.db, &slug, false, allow_draft).await?;
    let smoke = policy.scope=="smoke" && closed_test_card(&state,&product,&slug,&buyer);
    if smoke {
        if let Some(order) = smoke_order(&state.db, &state).await? {
            return Ok(visitor::no_store(Redirect::to(&format!("/account/orders/{order}"))));
        }
    }
    let npd = product.seller_npd;
    let pilot = if npd { super::npd::pilot(&state.db,product.id).await? } else { None };
    let shared=npd && policy.shared_npd && state.config.cloudpayments_mode=="live";
    let card = if shared { buyer.id!=product.seller_id && public_card(&state,&product).await? } else if npd {
        policy.npd && pilot.as_ref().is_some_and(|p| p.card(buyer.id)) && super::npd::card_ready(&state) && cloud_cards_enabled(&state.db).await?
    } else if smoke || private_sandbox_card(&state,buyer.id) {
        cloud_cards_enabled(&state.db).await?
    } else { public_card(&state,&product).await? };
    let company = if smoke || npd && !pilot.as_ref().is_some_and(|p|p.invoice(buyer.id)) {
        None
    } else { business(&state,&product).await? };
    let bank = company.as_ref().is_some_and(|(settings,billing)|settings.can_invoice()
        && (!npd || !settings.test && billing.sale_legal_model=="agent"));
    let single_card=card && (!npd || shared) && state.config.cloudpayments_mode=="live" && sqlx::query_scalar::<_,bool>("SELECT mode='mspos' FROM mspos_control").fetch_one(&state.db).await?;
    let company_card = !single_card && !npd && card && company_cards_allowed(&state) &&
        company.as_ref().is_some_and(|(settings,_)|settings.test==(state.config.cloudpayments_mode=="test"));
    if !card && !bank {
        return Ok(visitor::no_store((StatusCode::SERVICE_UNAVAILABLE, "Оформление заказа сейчас недоступно.")));
    }
    let price: i64 = sqlx::query_scalar("SELECT module_public_unit_price($1,$2)")
        .bind(product.id)
        .bind(product.price_kopecks)
        .fetch_one(&state.db)
        .await?;
    let discounts: Vec<(i32,i16)> = sqlx::query_as(
        "SELECT min_qty,discount_percent FROM module_volume_discounts WHERE module_id=$1 ORDER BY min_qty"
    ).bind(product.id).fetch_all(&state.db).await?;
    Ok(visitor::no_store(HtmlTemplate(CheckoutTemplate {
        terms:miropencart_templates::PurchaseTerms{update_months:product.update_months,support_months:product.support_months},
        basket: if smoke { None } else if basket.is_some() {
            basket
        } else {
            let b=super::basket::load(&state,&headers,lang.clone()).await?;
            b.items.iter().any(|i|i.slug==slug).then_some(b)
        },
        lang,
        slug,
        title: product.title.clone(),
        single_card,
        unit_price: Kopecks(if smoke { CLOSED_TEST_PRICE } else { price }),
        discounts: discounts
            .into_iter()
            .map(|(min_qty, discount_percent)| VolumeDiscountView {
                min_qty,
                discount_percent,
            })
            .collect(),
        request_id: Uuid::now_v7().to_string(),
        demo: false,
        test: if card {!npd && state.config.cloudpayments_mode == "test"} else {company.is_some_and(|(s,_)|s.test)},
        needs_domain: product.requires_domains(),
        needs_test_domain: product.supports_test_domains() && product.activation_sku.as_ref().is_none_or(|sku|state.config.activation_issuers.get(sku).is_some_and(|issuer| issuer.test_domains)),
        allow_deferred_domains: product.allow_deferred_domains,
        verified_email: buyer.email_verified && buyer.email.is_some(),
        receipt_email: buyer.email.unwrap_or_default(),
        smoke,
        card,
        company_card,
        bank,
    })))
}

fn smoke_target(state: &AppState, slug: &str, buyer: &customer::Customer) -> bool {
    state.config.cloudpayments_live_scope == "smoke"
        && state.config.cloudpayments_smoke_module == slug
        && buyer.email_verified
        && match state.config.cloudpayments_smoke_buyer {
            Some(id) => buyer.id == id,
            None => !state.config.cloudpayments_smoke_email.is_empty()
                && buyer.email.as_deref().is_some_and(|email| email.eq_ignore_ascii_case(&state.config.cloudpayments_smoke_email)),
        }
}

pub(super) async fn smoke_order(conn: impl sqlx::PgExecutor<'_>, state: &AppState) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT order_id FROM cloudpayments_orders WHERE smoke AND NOT smoke_released AND terminal_public_id=$1")
        .bind(&state.config.cloudpayments_public_id).fetch_optional(conn).await
}

pub async fn submit(
    state: AppState,
    slug: String,
    headers: HeaderMap,
    form: super::payments::CheckoutForm,
) -> Result<Response, AppError> {
    place(state,headers,vec![(slug,form)],false).await
}

pub(super) async fn place(state:AppState,headers:HeaderMap,mut lines:Vec<(String,super::payments::CheckoutForm)>,basket:bool)->Result<Response, AppError>{
    if lines.is_empty() || lines.len()>12{return Err(AppError::Forbidden)}
    let request_id=lines[0].1.request_id;
    let order_url=format!("/account/orders/{request_id}");
    let Some(buyer) = customer::current(&state, &headers).await? else {
        return Ok(visitor::no_store(Redirect::to("/auth/login")));
    };
    let email = buyer.email.as_deref().filter(|_| buyer.email_verified)
        .ok_or_else(|| AppError::BadRequest("Подтвердите почту в кабинете.".into()))?;
    let card_test=state.config.cloudpayments_mode=="test";
    let mut tx=state.db.begin().await?;
    let policy=super::sales::load(&state,&mut *tx,true).await?;
    let mut seen=std::collections::HashSet::new();
    let mut bank_route=None;
    let mut launch_widget=false;
    let mut combined=serde_json::Value::Null;
    let mut total=0_i64;

    let mut tracked=Vec::new();

    lines.sort_by(|x,y|x.0.cmp(&y.0));
    let fingerprint=if basket {
        use sha2::Digest;
        let payload:Vec<_>=lines.iter().map(|(slug,f)|json!([slug,f.displayed_kopecks,f.quantity,f.domains,f.test_domains,f.deferred_activation,f.payment_method,f.promo])).collect();
        Some(Sha256::digest(serde_json::Value::Array(payload).to_string().as_bytes()).to_vec())
    } else {None};
    if basket {
        if card_test || policy.scope=="smoke" || super::mspos::mode(&mut tx,&state).await?!="mspos" {return Err(AppError::Forbidden)}
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))").bind(buyer.id.to_string()).execute(&mut *tx).await?;
    }
    // A common lock order for overlapping multi-seller baskets avoids deadlocks and
    // permits concurrent customers to wait for the preceding reservation, not retry.
    {
        let slugs: Vec<&str> = lines.iter().map(|(slug,_)| slug.as_str()).collect();
        sqlx::query("WITH keys AS MATERIALIZED (
            SELECT DISTINCT hashtextextended('miro_promo_zero:' || p.seller_id::text || ':' ||
                CASE WHEN p.promo_zero_scope='per_module' THEN m.id::text ELSE 'all' END,44) AS k
            FROM modules m JOIN author_launch_program p ON p.seller_id=m.seller_id
            WHERE m.slug=ANY($1::text[]) AND p.status='active' AND p.promo_zero_scope<>'disabled'
            ORDER BY k)
            SELECT pg_advisory_xact_lock(k) FROM keys ORDER BY k")
            .bind(slugs).execute(&mut *tx).await?;
    }
    let raw_direct_ref = headers.get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(';').find_map(|pair| {
            let (name,value) = pair.trim().split_once('=')?;
            (name=="miro_author_ref" && value.len()<=150).then_some(value)
        })).unwrap_or_default();
    let direct_key: Option<Vec<u8>> = if raw_direct_ref.is_empty() { None } else {
        Some(sqlx::query_scalar("SELECT referral_cookie_key FROM author_fee_policy WHERE singleton")
            .fetch_one(&mut *tx).await?)
    };
    for (pos,(slug,form)) in lines.into_iter().enumerate(){
    if form.request_id!=request_id || basket && (form.payment_method!="card" || form.quantity!=1 || !form.promo.is_empty()){return Err(AppError::Forbidden)}
    let method = match form.payment_method.as_str() {
        "" | "card" => "card",
        "company_card" => "company_card",
        "bill" => "bill",
        _ => return Err(AppError::BadRequest("Выберите способ оплаты.".into())),
    };
    let is_bank = method=="bill";
    let product = get_product(&mut *tx, &slug, true, policy.scope=="smoke" && smoke_target(&state,&slug,&buyer)).await?;
    // The row is locked until the INSERT trigger snapshots this exact offer.
    if form.terms.as_deref().unwrap_or("0/3")!=format!("{}/{}",product.update_months,product.support_months) {
        return Err(AppError::BadRequest("Условия покупки изменились. Обновите страницу и проверьте сроки.".into()));
    }
    let smoke = policy.scope=="smoke" && closed_test_card(&state,&product,&slug,&buyer);
    if smoke {
        if form.displayed_kopecks != Some(CLOSED_TEST_PRICE) {
            return Err(AppError::BadRequest("Цена изменилась. Обновите страницу и проверьте сумму.".into()));
        }
        if method != "card" || form.quantity != 1 || !form.promo.trim().is_empty() {
            return Err(AppError::BadRequest("Закрытая проверка рассчитана на одну лицензию с оплатой картой.".into()));
        }
        if !super::downloads::verify_current_release(&state,product.id).await? {
            return Err(AppError::BadRequest("Подготовьте проверенный архив для закрытого заказа.".into()));
        }
        if let Some(order) = smoke_order(&mut *tx,&state).await? {
            return Ok(visitor::no_store(Redirect::to(&format!("/account/orders/{order}"))));
        }
    }
    if pos==0 {
        let existing:Option<(Uuid,Uuid,Option<Vec<u8>>)>=sqlx::query_as(
            "SELECT o.buyer_id,i.module_id,o.cart_digest FROM orders o JOIN order_items i ON i.order_id=o.id
             WHERE o.id=$1 ORDER BY i.receipt_position,i.id LIMIT 1")
            .bind(request_id).fetch_optional(&mut *tx).await?;
        if let Some((owner,module,digest))=existing {
            if owner!=buyer.id || module!=product.id || digest!=fingerprint{return Err(AppError::NotFound)}
            return Ok(visitor::no_store(Redirect::to(&order_url)));
        }
    }
    let not_available=|| AppError::Classified(StatusCode::BAD_REQUEST,"Этот способ оплаты сейчас недоступен.","payments_unconfigured");
    let mut company = if method!="card" {
        let details=elba::Company::checked(&form.company_name,&form.company_inn,&form.company_kpp,&form.company_address)?;
        let (settings,billing)=business(&state,&product).await?.ok_or_else(not_available)?;
        if is_bank && !settings.can_invoice() || !is_bank && (!company_cards_allowed(&state) || settings.test!=card_test) {return Err(not_available());}
        Some((details,settings,billing))
    } else {None};
    if !is_bank && !sqlx::query_scalar::<_,bool>("SELECT cards FROM acquiring_routes WHERE provider='cloudpayments' FOR SHARE").fetch_one(&mut *tx).await? {
        return Err(not_available());
    }
    let npd = sqlx::query_scalar("SELECT tax_regime='npd' OR legal_type='self_employed_npd'
        FROM seller_profiles WHERE user_id=$1 FOR UPDATE").bind(product.seller_id)
        .fetch_optional(&mut *tx).await?.unwrap_or(false);
    if npd!=product.seller_npd {return Err(not_available())}
    let shared=npd && policy.shared_npd && !is_bank;
    if shared && (card_test || method!="card" || buyer.id==product.seller_id || product.direct_seller || !public_card(&state,&product).await?) {return Err(not_available())}
    let test=if is_bank {company.as_ref().is_some_and(|(_,s,_)|s.test)} else {!npd && card_test};
    if !is_bank && !test && !policy.permits(smoke,product.direct_seller,npd && !shared){return Err(not_available())}
    let buyer_kind = if company.is_some() { "b2b_entity" } else { "b2c_individual" };
    if basket && (buyer.id==product.seller_id || npd && !shared){return Err(not_available())}

    let pilot = if npd && !shared {
        let p=super::npd::pilot(&mut *tx,product.id).await?.ok_or_else(not_available)?;
        let permitted = if is_bank {
            company.as_ref().is_some_and(|(details,_,billing)|p.accepts_company(buyer.id,&details.inn) && billing.sale_legal_model=="agent")
        } else { method=="card" && p.card(buyer.id) && super::npd::card_ready(&state) };
        if !permitted || test || form.quantity!=1 || !product.checkout_ready || product.direct_seller
            || product.protection_type!="none" || product.activation_sku.is_some() {
            return Err(not_available());
        }
        if let Some(id)=super::npd::existing(&mut tx,&p,buyer_kind).await? {
            return Ok(visitor::no_store(Redirect::to(&format!("/account/orders/{id}"))));
        }
        Some(p)
    } else { None };
    if (!npd && !is_bank && !smoke && !private_sandbox_card(&state,buyer.id) && !public_card(&state,&product).await?) || !activation_ready(&state,&product,test) {
        return Ok(visitor::no_store(StatusCode::SERVICE_UNAVAILABLE));
    }
    let settlement=if !product.direct_seller && !test {
        let route=crate::services::payouts::route(&mut *tx,product.seller_id,true).await?;
        if npd && (route.mode!="operating" || !(matches!(route.bank.as_str(),"tochka"|"tbank") || shared && route.bank=="sber")) { return Err(not_available()); }
        if route.mode=="nominal" {
            let Some((_,settings,billing))=company.as_mut() else {return Err(not_available())};
            if !is_bank || !route.invoice(settings,billing) {return Err(not_available())}
        } else if let Some((_,settings,billing))=company.as_mut() {
            // Re-read the ordinary billing settings after locking the policy in case
            // the operator changed routes between preview and submission.
            let original=elba::checkout_settings(&state).await?.ok_or_else(not_available)?;
            if original.organization!=settings.organization || original.test!=settings.test {return Err(not_available())}
            billing.bank=original.bank().ok_or_else(not_available)?.clone();
            settings.bank_id=original.bank_id;
        }
        Some(route)
    }else{None};
    let mut bound = Vec::new();
    let mut pairs = Vec::new();
    let needs_domain = product.requires_domains();
    let deferred_requested = needs_domain
        && product.allow_deferred_domains
        && form
            .deferred_activation
            .as_deref()
            .is_some_and(|v| matches!(v, "1" | "on" | "true"));
    if !form.test_domains.trim().is_empty() && (!needs_domain || !product.supports_test_domains() || deferred_requested && form.domains.trim().is_empty()) {
        return Err(AppError::BadRequest("Тестовый домен можно указать только вместе с основным для поддерживаемой лицензии.".into()));
    }
    let (activation_mode, assigned_slots, pending_slots): (&'static str, i32, i32) = if needs_domain {
        if deferred_requested && form.domains.trim().is_empty() {
            ("deferred", 0, form.quantity)
        } else {
            let main = ordered_domains(&form.domains, form.quantity).map_err(|e| if basket {
                AppError::BadRequest(format!("{} · проверьте основной домен. Пример — shop.ru", product.title))
            } else { e })?;
            if !form.test_domains.trim().is_empty() && product.activation_sku.as_ref().is_some_and(|sku|!state.config.activation_issuers.get(sku).is_some_and(|issuer|issuer.test_domains)){
                return Err(AppError::BadRequest("Для этой лицензии доступен только основной домен.".into()));
            }
            let development = if product.supports_test_domains() && !form.test_domains.trim().is_empty() {
                if form.test_domains.lines().count() > main.len() {
                    return Err(AppError::BadRequest("Укажите по одному тестовому домену на строку".into()));
                }
                form.test_domains.lines().map(|line| {
                    if line.trim().is_empty() { Ok(None) } else { parse_domain(line.trim()).map(Some).map_err(|e| if basket {AppError::BadRequest(format!("{} · проверьте тестовый домен.",product.title))}else{e}) }
                }).collect::<Result<Vec<_>, _>>()?
            } else {
                Vec::new()
            };
            let mut development_names=BTreeSet::new();
            for (index, domain) in main.iter().enumerate() {
                let development = development.get(index).and_then(Option::as_ref);
                if development.is_some_and(|v| v == domain || main.contains(v) || development_names.contains(v)) {
                    return Err(AppError::BadRequest("Тестовый домен должен отличаться от рабочих доменов".into()));
                }
                if let Some(name)=development {development_names.insert(name.clone());}
                pairs.push(serde_json::json!({"main":domain,"test":development}));
            }
            let assigned = main.len() as i32;
            bound = main;
            ("immediate", assigned, (form.quantity - assigned).max(0))
        }
    } else {
        ("immediate", 0, 0)
    };
    if basket {
        if !form.test_domains.is_empty() && (!product.supports_test_domains() || !needs_domain) {return Err(invalid_domain())}
        for name in bound.iter().map(String::as_str).chain(pairs.iter().filter_map(|row|row["test"].as_str())){
            if !seen.insert((product.id,name.to_owned())){return Err(AppError::BadRequest("Домен уже указан для этого модуля.".into()))}
        }
    }
    if product.builtin_license {crate::services::service_key("LICENSING_MASTER_KEY")?;}
    let active:Option<(Uuid,bool,bool,bool,String)>=sqlx::query_as(
        "SELECT o.id,coalesce(o.cart_digest=$14 AND p.fiscal_source='mspos',false),
                coalesce(p.embedded AND p.payment_url IS NULL,false),
                p.checked_at IS NOT NULL OR p.checked_transaction_id IS NOT NULL,
                coalesce(to_char(p.expires_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),'')
         FROM orders o JOIN order_items i ON i.order_id=o.id
         LEFT JOIN business_orders b ON b.order_id=o.id AND o.provider='bank_invoice'
         LEFT JOIN cloudpayments_orders p ON p.order_id=o.id
         WHERE o.buyer_id=$1 AND i.module_id=$2 AND o.status='pending' AND i.qty=$3 AND o.id<>$12 AND ($13 OR o.cart_digest IS NULL)
           AND coalesce(p.smoke,false)=$5 AND coalesce(p.is_test,b.is_test)=$6
           AND i.bound_domains=$4 AND (i.license_domains=$7 OR ($13 AND cardinality(i.bound_domains)>0)) AND o.provider=$8
           AND i.activation_mode=$9 AND i.builtin_license=$10 AND i.license_subdomains=$11 AND (
             b.order_id IS NOT NULL OR p.checked_at IS NOT NULL OR p.checked_transaction_id IS NOT NULL OR p.expires_at>clock_timestamp())
         ORDER BY o.created_at,o.id LIMIT 1"
    ).bind(buyer.id).bind(product.id).bind(form.quantity).bind(&bound).bind(smoke).bind(test).bind(serde_json::Value::Array(pairs.clone()))
        .bind(if is_bank {"bank_invoice"} else {"cloudpayments"}).bind(activation_mode).bind(product.builtin_license).bind(product.allow_subdomains).bind(request_id).bind(basket).bind(&fingerprint).fetch_optional(&mut *tx).await?;
    if let Some((id,same,embedded,checking,until))=active.filter(|_|basket || !npd) {
        // A later matching line can follow uncommitted inserts. Drop the whole new transaction.
        tx.rollback().await?;
        let mut reply=visitor::no_store(Redirect::to(&format!("/account/orders/{id}")));
        if basket && (!same || checking) {
            let item=match bound.first(){Some(domain)=>format!("{} · {domain}",product.title),None=>product.title.clone()};
            let reason=if checking {format!("{item} — проверяем платёж. Не оплачивайте повторно.")}
                else {format!("{item} уже в другом заказе до {until} МСК. Откройте его или уберите эту лицензию из корзины.")};
            reply.extensions_mut().insert(PendingConflict(reason));
        } else if basket && embedded {
            reply.extensions_mut().insert(FreshWidget);
        }
        return Ok(reply);
    }
    let quote = if smoke {
        pricing::Quote { unit: CLOSED_TEST_PRICE, total: CLOSED_TEST_PRICE, percent: 0, promo: None }
    } else { pricing::quote(
        &mut tx,
        product.id,
        product.price_kopecks,
        form.quantity,
        &form.promo,
        Some((buyer.id, test)),
    )
    .await? };
    if npd && !sqlx::query_scalar::<_,bool>("SELECT commerce_allowed($1,$2)")
        .bind(product.seller_id).bind(quote.total).fetch_one(&mut *tx).await? {
        return Err(AppError::BadRequest("Продажа приостановлена до сверки лимита НПД.".into()));
    }
    let fiscal_cfg = elba::load_fiscal_config(&mut *tx).await?;
    let sale_legal_model = if product.direct_seller {
        "direct_platform".to_owned()
    } else if let Some((_, _, billing)) = &company {
        if billing.sale_legal_model.is_empty() {
            if billing.is_agent_sale {
                "agent".to_owned()
            } else {
                "direct_platform".to_owned()
            }
        } else {
            billing.sale_legal_model.clone()
        }
    } else {
        "agent".to_owned()
    };

    if npd && (sale_legal_model != "agent" || product.direct_seller) {
        return Err(not_available());
    }
    let direct_ref_code = direct_key.as_ref()
        .and_then(|key| verify_author_cookie(key,product.seller_id,raw_direct_ref,time::OffsetDateTime::now_utc().unix_timestamp()))
        .unwrap_or_default();

    // A site-wide coupon or an administrator's promotion is not seller attribution.
    let own_promo = if let Some(promo) = quote.promo {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM module_promo_codes WHERE id=$1 AND module_id=$2 AND created_by=$3)"
        ).bind(promo).bind(product.id).bind(product.seller_id).fetch_one(&mut *tx).await?
    } else { false };
    let direct_link = !direct_ref_code.is_empty();
    let is_direct_author_traffic = own_promo || direct_link;
    let mut partner_cap_bps: i16 = 5000;
    let (fee_bps, schedule_id, commission_reason): (i16, Option<Uuid>, String) = if let Some(bps) = fixed_sale_fee(&sale_legal_model, product.staff_fee_bps) {
        (bps, None, "fixed_platform_model".to_owned())
    } else {
        // 1. Baseline from custom module override or active commission_schedules
        let (mut best_bps, mut best_sched, mut best_reason): (i16, Option<Uuid>, String) =
            if let Some(custom_bps) = product.custom_commission_bps {
                (custom_bps.clamp(0, 5000), None, "custom_module_rate".to_owned())
            } else {
                let sched: Option<(Uuid, i16)> = sqlx::query_as(
                    "SELECT id, fee_bps
                     FROM live_commission_schedules
                     WHERE effective_period @> now()
                       AND (
                         (scope_kind = 'module' AND scope_id = $1) OR
                         (scope_kind = 'seller' AND scope_id = $2) OR
                         (scope_kind = 'category' AND scope_id = $3) OR
                         scope_kind = 'global'
                       )
                     ORDER BY scope_priority ASC
                     LIMIT 1",
                )
                .bind(product.id)
                .bind(product.seller_id)
                .bind(product.category_id)
                .fetch_optional(&mut *tx)
                .await?;
                match sched {
                    Some((id, bps)) => (bps.clamp(0, 5000), Some(id), "commission_schedule".to_owned()),
                    None => (fiscal_cfg.default_agent_fee_bps.clamp(0, 5000), None, "base_tariff".to_owned()),
                }
            };

        // Recover a concurrent publication/signature where neither trigger could see the
        // other transaction. Normal checkout only reads the already materialised window.
        if !test && !smoke {
            sqlx::query("SELECT first50_sync($1) WHERE NOT EXISTS (
               SELECT FROM author_launch_program p WHERE p.seller_id=$1 AND
                 (p.joining_id IS NULL OR p.catalog_until<=now() OR p.status<>'active' OR EXISTS(
                   SELECT FROM first50_modules m WHERE m.participant=p.id AND m.module_id=$2)))
               AND NOT EXISTS(SELECT FROM first50_seats WHERE slot=50 AND NOT EXISTS
                 (SELECT FROM author_launch_program WHERE seller_id=$1))")
              .bind(product.seller_id).bind(product.id).execute(&mut *tx).await?;
        }
        let (scope,sales_limit,gmv_cap,direct_rate,window_open,cap,launch): (String,i32,i64,i16,bool,i16,Option<i16>) =
            sqlx::query_as(include_str!("first50_quote.sql"))
             .bind(product.seller_id).bind(product.id).fetch_one(&mut *tx).await?;
        partner_cap_bps = cap;
        if let Some(rate) = launch.filter(|rate| *rate < best_bps) {
            best_bps = rate;
            best_sched = None;
            best_reason = format!("first50_migration_{rate}bps");
        }
        if is_direct_author_traffic && direct_rate < best_bps {
            best_bps = direct_rate;
            best_sched = None;
            best_reason = format!("direct_author_traffic_{direct_rate}bps");
        }

        if window_open && scope != "disabled" && sales_limit > 0 && gmv_cap > 0
            && best_bps > 0 && quote.total > 0 && !test && !smoke {
            let scope_key = if scope == "per_module" {
                format!("miro_promo_zero:{}:{}", product.seller_id, product.id)
            } else {
                format!("miro_promo_zero:{}:all", product.seller_id)
            };
            // Never wait on a second basket lock out of order. An overlapping checkout
            // can be safely retried before a payment or order has been committed.
            if !sqlx::query_scalar::<_,bool>("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 44))")
                .bind(&scope_key).fetch_one(&mut *tx).await? {
                return Err(AppError::BadRequest("Обновляется квота автора. Повторите оформление через секунду.".into()));
            }

            // The payment row for a basket is created after its last line. Count earlier
            // lines of this basket once, in addition to committed orders and live holds.
            let (used_sales, used_gmv): (i64, i64) = sqlx::query_as(
                "SELECT count(*)::bigint, coalesce(sum(line_total_kopecks),0)::bigint FROM (
                    SELECT line_total_kopecks FROM author_quota_items
                    WHERE seller_id=$1 AND ($2::uuid IS NULL OR module_id=$2) AND order_id<>$3
                    UNION ALL
                    SELECT line_total_kopecks FROM order_items
                    WHERE seller_id=$1 AND ($2::uuid IS NULL OR module_id=$2) AND order_id=$3
                    AND commission_reason LIKE 'promo_zero_%'
                 ) usage"
            ).bind(product.seller_id).bind((scope == "per_module").then_some(product.id))
             .bind(request_id).fetch_one(&mut *tx).await?;
            if used_sales < i64::from(sales_limit) && used_gmv < gmv_cap {
                best_bps = 0;
                best_sched = None;
                best_reason = if scope == "per_module" {
                    format!("promo_zero_per_module_{}_{}", used_sales + 1, sales_limit)
                } else {
                    format!("promo_zero_per_seller_{}_{}", used_sales + 1, sales_limit)
                };
            }
        }

        let total_bps = if sale_legal_model == "sublicense_platform" {
            best_bps.saturating_add(fiscal_cfg.sublicense_extra_fee_bps).min(5000)
        } else {
            best_bps
        };
        (total_bps, best_sched, best_reason)
    };
    let referral_payout_capped = fee_bps < 1000;

    let split = crate::services::ledger::calculate_split(quote.total, i64::from(fee_bps), 0, false);
    let seller_agreement_id: Option<Uuid> = if product.direct_seller {
        None
    } else {
        crate::services::esignature::seller_agreement(&mut *tx, product.seller_id, sale_legal_model == "sublicense_platform").await?
    };
    if !product.direct_seller && !test && seller_agreement_id.is_none() {
        return Err(not_available());
    }
    let (applied_vat_code, requires_agent_vat_journal) = if sale_legal_model == "direct_platform" {
        (fiscal_cfg.direct_vat_code, false)
    } else if npd {
        (None,false)
    } else if let Some((_, _, billing)) = &company {
        (billing.applied_vat_code, billing.requires_vat_journal)
    } else {
        let vat: Option<i32> = sqlx::query_scalar(
            "SELECT CASE
                        WHEN sp.legal_type = 'self_employed_npd' THEN NULL
                        WHEN sts.id IS NOT NULL THEN sts.vat_code
                        ELSE f.vat_code
                    END
             FROM users u
             LEFT JOIN seller_profiles sp ON sp.user_id = u.id
             LEFT JOIN marketplace_seller_fiscal f ON f.seller_id = u.id
             LEFT JOIN seller_tax_schedules sts ON sts.seller_id=u.id AND sts.valid_during @> now()
             WHERE u.id = $1",
        )
        .bind(product.seller_id)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        // При продаже физлицу по карте счёт-фактура не выставляется (п. 7 ст. 168 НК РФ), журнал с/ф не нужен.
        (vat, false)
    };

    let source = if !is_bank && !test && (!npd || shared) {
        super::mspos::mode(&mut tx,&state).await?
    } else if npd {"npd_kkt".to_owned()} else {state.config.cloudpayments_fiscal_mode.clone()};
    let local_kkt=source=="mspos";
    if shared && !local_kkt {return Err(not_available())}
    if local_kkt && !product.direct_seller && (sale_legal_model!="agent" || !policy.seller_enabled(product.category.as_deref())
        || !super::sales::agent_device(&mut *tx).await? || !super::sales::reconciliation(&mut *tx).await?) {return Err(not_available());}
    if local_kkt && (product.direct_seller && sale_legal_model!="direct_platform" || method!="card" || form.quantity!=1
        || applied_vat_code.is_some() || fiscal_cfg.kkt_taxation_system!=1 || !valid_contact(email)
        || !valid_item(&product.title.replace('‑',"-")) || !(1..=100000000).contains(&quote.total)
        || smoke && (!product.direct_full_payment() || product.title!="Визитка магазина в Schema.org" || quote.total!=CLOSED_TEST_PRICE)
        || !smoke && (form.displayed_kopecks!=Some(quote.total) || !super::sales::catalog(&state,&mut *tx).await?
            || !super::downloads::verify_current_release(&state,product.id).await?)) {
        return Err(not_available());
    }
    let fiscal = if is_bank {json!({})} else {receipt(
        &state,
        &mut tx,
        &product,
        &fiscal_cfg,
        &sale_legal_model,
        applied_vat_code,
        email,
        quote.unit,
        form.quantity,
        quote.total,
        test,
        npd,
        &source,
    )
    .await?};
    let mut fiscal=fiscal;
    if !is_bank && let Some((details,_,_))=&company {
        let receipt=&mut fiscal["cloudpayments"]["customerReceipt"];
        receipt["customerInfo"]=json!(details.name);
        receipt["customerInn"]=json!(details.inn);
    }
    if basket && (!local_kkt || quote.promo.is_some()){return Err(not_available())}
    if pos==0 {
        total=quote.total;
        combined=fiscal.clone();
    sqlx::query(
        "INSERT INTO orders(id,buyer_id,provider,buyer_kind,total_kopecks,fiscal_receipt_status,fiscal_receipt_payload,cart_digest)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)"
    ).bind(form.request_id).bind(buyer.id)
        .bind(if is_bank {"bank_invoice"} else {"cloudpayments"}).bind(buyer_kind).bind(quote.total)
        .bind(if is_bank {"not_required"} else {"pending_payment"}).bind(fiscal).bind(&fingerprint).execute(&mut *tx).await?;
    } else {
        total=total.checked_add(quote.total).filter(|v|*v<=100000000).ok_or_else(not_available)?;
        combined["cloudpayments"]["customerReceipt"]["Items"].as_array_mut().ok_or_else(not_available)?.push(fiscal["cloudpayments"]["customerReceipt"]["Items"][0].clone());
        combined["cloudpayments"]["customerReceipt"]["amounts"]["electronic"]=json!(decimal(total));
        sqlx::query("UPDATE orders SET total_kopecks=$2,fiscal_receipt_payload=$3 WHERE id=$1 AND status='pending'")
            .bind(request_id).bind(total).bind(&combined).execute(&mut *tx).await?;
    }
    if direct_link {
        sqlx::query("UPDATE orders SET seller_direct_ref_code = $2 WHERE id = $1 AND seller_direct_ref_code = ''")
            .bind(form.request_id)
            .bind(direct_ref_code)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,discount_percent,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,applied_fee_bps,commission_schedule_id,applied_vat_code,requires_agent_vat_journal,sale_legal_model,bound_domains,license_domains,seller_agreement_id,activation_mode,assigned_slots,pending_slots,builtin_license,license_subdomains,receipt_position,npd_inn,test_copy,commission_reason,referral_payout_capped,partner_cap_bps)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,CASE WHEN $24 THEN (SELECT inn FROM seller_agreements WHERE id=$17) END,$25,$26,$27,$28)"
    ).bind(form.request_id).bind(product.id).bind(product.seller_id).bind(form.quantity).bind(quote.unit)
        .bind(quote.percent).bind(quote.total).bind(split.platform_fee_total_kopecks).bind(split.seller_net_kopecks)
        .bind(fee_bps).bind(schedule_id).bind(applied_vat_code).bind(requires_agent_vat_journal)
        .bind(&sale_legal_model).bind(bound).bind(serde_json::Value::Array(pairs)).bind(seller_agreement_id)
        .bind(activation_mode).bind(assigned_slots).bind(pending_slots).bind(product.builtin_license).bind(product.allow_subdomains).bind(pos as i32).bind(npd).bind(product.supports_test_domains() && product.activation_sku.as_ref().is_none_or(|sku| state.config.activation_issuers.get(sku).is_some_and(|issuer|issuer.test_domains))).bind(&commission_reason).bind(referral_payout_capped).bind(if referral_payout_capped { partner_cap_bps } else { 10000_i16 }).execute(&mut *tx).await?;
    if let Some(route)=settlement {
        let first=bank_route.is_none();
        if first {route.freeze(&mut tx,form.request_id).await?;bank_route=Some((route.bank.clone(),route.mode.clone()));}
        else if bank_route.as_ref()!=Some(&(route.bank.clone(),route.mode.clone())) || route.mode!="operating"{return Err(not_available())}
        if local_kkt && sale_legal_model=="agent" && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM cp_order_sources WHERE sale=$1)").bind(request_id).fetch_one(&mut *tx).await? {
            let (_,destination)=super::finance::selected(&mut tx).await?;
            if let Some((bank,digest))=destination {
                let rows=sqlx::query("INSERT INTO cp_order_sources(sale,bank,digest)
                  SELECT $1,$2,$3 FROM settlement_bindings b JOIN settlement_profiles f USING(revision)
                  WHERE b.scope='market' AND b.entity=$1 AND encode(sha256(convert_to('bank-account-v1/'||(f.accounts->($2::text)->>'bik')||'/'||(f.accounts->($2::text)->>'account'),'UTF8')),'hex')=$3
                    AND length(f.accounts->($4::text)->>'account')=20 AND length(f.accounts->($4::text)->>'bik')=9")
                  .bind(form.request_id).bind(bank).bind(digest).bind(&route.bank).execute(&mut *tx).await?;
                if rows.rows_affected()!=1 {return Err(not_available())}
            } else if shared || std::env::var("MSPOS_SHARED_AGENCY").as_deref()==Ok("1"){return Err(not_available())}
        }
        if shared && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM npd_orders WHERE order_id=$1)").bind(request_id).fetch_one(&mut *tx).await? {
                let rows=sqlx::query("INSERT INTO npd_orders(order_id,kind,seller_inn,seller_agreement,account_digest,bank,source_bik,source_account)
                  SELECT $1,'b2c_individual',a.inn,a.id,encode(sha256(convert_to('bank-account-v1/'||(f.accounts->($2::text)->>'bik')||'/'||(f.accounts->($2::text)->>'account'),'UTF8')),'hex'),$2,f.accounts->($2::text)->>'bik',f.accounts->($2::text)->>'account'
                  FROM settlement_bindings b JOIN settlement_profiles f USING(revision) JOIN seller_agreements a ON a.id=$3
                  WHERE b.scope='market' AND b.entity=$1 AND a.user_id=$4")
                  .bind(form.request_id).bind(&route.bank).bind(seller_agreement_id.ok_or_else(not_available)?).bind(product.seller_id).execute(&mut *tx).await?;
                if rows.rows_affected()!=1{return Err(not_available())}
        }
        if let Some(pilot)=pilot {
            let bank=if let Some((_,_,billing))=&company { billing.bank.clone() } else {
                elba::checkout_settings(&state).await?.and_then(|settings|settings.bank().cloned()).ok_or_else(not_available)?
            };
            super::npd::freeze(&mut tx,&pilot,form.request_id,buyer_kind,company.as_ref().map(|(details,_,_)|details),
                seller_agreement_id.ok_or_else(not_available)?,&route.bank,&bank).await?;
        }
    }
    if pos==0 && !is_bank {
        let terminal=if npd && !shared { super::npd::acquiring(&state).ok_or_else(not_available)?.0 }
            else { state.config.cloudpayments_public_id.clone() };
        launch_widget=sqlx::query_scalar("INSERT INTO cloudpayments_orders(order_id,is_test,email,promo_id,fiscal_source,terminal_public_id,smoke,embedded)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$5='mspos' AND coalesce((SELECT embedded FROM cp_checkout_display ORDER BY revision DESC LIMIT 1),false)) RETURNING embedded")
            .bind(form.request_id).bind(test).bind(email).bind(quote.promo)
            .bind(&source).bind(terminal).bind(smoke).fetch_one(&mut *tx).await?;
    }
    if let Some((details,settings,billing))=company {
        sqlx::query("INSERT INTO business_orders(order_id,organization_id,bank_id,buyer_data,billing_snapshot,is_test,promo_id)
                     VALUES ($1,$2,$3,$4,$5,$6,$7)")
            .bind(form.request_id).bind(&settings.organization).bind(&settings.bank_id)
            .bind(sqlx::types::Json(details)).bind(sqlx::types::Json(billing))
            .bind(test).bind(if is_bank {quote.promo} else {None}).execute(&mut *tx).await?;
        if is_bank {elba::queue_document(&mut tx,form.request_id,&settings.organization,"bill",settings.bills).await?;}
    }
    if !test && !smoke {tracked.push(product.id);}
    }
    tx.commit().await?;
    if !tracked.is_empty() && let Ok(Some(visitor)) = super::promotion::visitor(&state,&headers).await {
        for id in tracked {let _ = crate::services::promotion::measurement::associate_order(&state,visitor,request_id,id).await;}
    }
    let mut reply=visitor::no_store(Redirect::to(&order_url));
    // Replays of the same request ID never launch a widget.
    if basket && launch_widget { reply.extensions_mut().insert(FreshWidget); }
    Ok(reply)
}

#[derive(Clone)]
pub(super) struct FreshWidget;

#[derive(Clone)]
pub(super) struct PendingConflict(pub String);

pub(super) fn cover_path(cover:Option<String>)->String {
    cover.filter(|path| (path.starts_with("/media/images/") || path.starts_with("/static/products/"))
        && !path.contains("..") && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))).unwrap_or_default()
}

fn invalid_domain() -> AppError {
    AppError::BadRequest(
        "Укажите по одному разному домену магазина на каждую лицензию, без пути и порта".into(),
    )
}

pub(super) fn parse_domain(raw: &str) -> Result<String, AppError> {
    let host = raw.strip_prefix("https://").or_else(|| raw.strip_prefix("http://")).unwrap_or(raw);
    let host = host.trim_end_matches('/').trim_end_matches('.');
    if host.is_empty() || host.len() > 253 || host.contains([':', '/', '@', '?', '#', '\\', '%']) {
        return Err(invalid_domain());
    }
    let url::Host::Domain(host) = url::Host::parse(host).map_err(|_| invalid_domain())? else {
        return Err(invalid_domain());
    };
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if !host.contains('.') || host.split('.').any(|p| p.starts_with('-') || p.ends_with('-')
        || p.is_empty() || p.len()>63 || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
        return Err(invalid_domain());
    }
    Ok(host.to_owned())
}

fn ordered_domains(input: &str, quantity: i32) -> Result<Vec<String>, AppError> {
    let domains = input.lines().map(str::trim).filter(|s| !s.is_empty()).map(parse_domain)
        .collect::<Result<Vec<_>,_>>()?;
    if domains.len() != quantity as usize || domains.iter().collect::<BTreeSet<_>>().len() != domains.len() {
        return Err(invalid_domain());
    }
    Ok(domains)
}

pub(super) fn decimal(amount: i64) -> serde_json::Number {
    // All values are integral kopecks, and checkout amounts are bounded.
    serde_json::Number::from_f64(amount as f64 / 100.0).unwrap_or_else(|| 0.into())
}

#[allow(clippy::too_many_arguments)]
async fn receipt(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    product: &Product,
    fiscal_cfg: &elba::PlatformFiscalConfig,
    sale_legal_model: &str,
    vat_code: Option<i32>,
    email: &str,
    unit: i64,
    quantity: i32,
    total: i64,
    test: bool,
    npd: bool,
    source: &str,
) -> Result<Value, AppError> {
    let use_cloud_checks = matches!(source,"cloud_checks"|"mspos");
    let seller: Option<(Option<String>, Option<String>, Option<String>)> = if sale_legal_model == "agent" && !use_cloud_checks {
        sqlx::query_as(
            "SELECT coalesce(sp.legal_name,u.seller_legal_name),coalesce(sp.inn,u.seller_inn),u.seller_phone
             FROM users u LEFT JOIN seller_profiles sp ON sp.user_id=u.id WHERE u.id=$1",
        ).bind(product.seller_id).fetch_optional(&mut **tx).await?
    } else { None };
    let config_error =
        || AppError::Classified(StatusCode::BAD_REQUEST,"Приём платежей для этого продавца ещё не настроен","payments_unconfigured");
    let mut item = json!({
        "label": format!("Право использования модуля «{}»", product.title.replace('‑',"-")).chars().take(128).collect::<String>(),
        "price": decimal(unit),
        "quantity": quantity,
        "amount": decimal(total),
        "vat": vat_code,
        "method": 4,
        "object": 9,
        "measurementUnit": "шт"
    });
    if npd && source!="mspos" {
        item["unitCode"]=json!(0);
        if let Some(fields)=item.as_object_mut() {fields.remove("measurementUnit");}
    }
    if source=="mspos" && sale_legal_model=="agent" {
        let (name,inn,phone)=local_supplier(&mut **tx,product.seller_id).await?.ok_or_else(config_error)?;
        item["AgentSign"]=json!(64);
        item["PurveyorData"]=json!({"Name":name,"Inn":inn,"Phone":phone});
    } else if use_cloud_checks {
        if !test && !product.direct_full_payment() && !(source=="mspos" && product.direct_seller && sale_legal_model=="direct_platform") {
            return Err(config_error());
        }
    } else if sale_legal_model == "agent" {
        if let Some((Some(name), Some(inn), phone)) = seller {
            let phone = phone.unwrap_or_default();
            if name.trim().is_empty()
                || crate::services::commission::validate_inn_checksum(&inn).is_err()
                || ((!test || npd || fiscal_cfg.require_purveyor_tags) && phone.trim().is_empty())
            {
                return Err(config_error());
            }
            item["AgentSign"] = json!(6);
            item["PurveyorData"] = json!({"Name":name,"Inn":inn,"Phone":phone});
        } else if !test {
            return Err(config_error());
        }
    }
    Ok(json!({"cloudpayments":{"customerReceipt":{
        "Items":[item],
        "email":email,
        "isBso":false,
        "taxationSystem": fiscal_cfg.kkt_taxation_system,
        "calculationPlace":state.config.primary_origin.host_str(),
        "isInternetPayment":true,
        "russiaTimeZone":2,
        "amounts":{"electronic":decimal(total)}
    }}}))
}

#[derive(sqlx::FromRow)]
struct OrderView {
    embedded:bool,
    checked: bool,
    ordered: String,
    module_id: Uuid,
    provider: String,
    title: String,
    slug: String,
    status: String,
    expires: bool,
    is_test: bool,
    total: i64,
    unit: i64,
    qty: i32,
    domains: Vec<String>,
    activation_pending: bool,
    activation_delivered: bool,
    activation_delayed: bool,
    within_poll_window: bool,
    refunded: i64,
    receipt_email: String,
    smoke: bool,
    receipt_status: String,
    terminal_public_id: Option<String>,
    npd_kkt:bool,
}

#[derive(Deserialize)]
pub struct ReturnHint {
    payment: Option<String>,
}

// Browser return URLs are untrusted navigation hints. Only our ledger can
// authorize downloads or decide the outcome of an initiated payment.
fn result_view(status:&str, expired:bool, checked:bool, hint:Option<&str>, bank:bool) -> &'static str {
    match status {
        "paid" => "paid",
        "refunded" => "refunded",
        "failed" => "failed",
        "pending" if bank => "invoice",
        "pending" if expired => "expired",
        "pending" if checked || matches!(hint,Some("success"|"fail")) => "checking",
        "pending" if hint==Some("unavailable") => "unavailable",
        "pending" => "ready",
        _ => "cancelled",
    }
}

pub async fn order(
    axum::extract::Query(hint): axum::extract::Query<ReturnHint>,
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let buyer = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let row: OrderView = sqlx::query_as(
        "SELECT coalesce(p.embedded AND p.payment_url IS NULL,false) AS embedded,p.checked_at IS NOT NULL AS checked,
                to_char(coalesce(o.paid_at,o.created_at) AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY · HH24:MI') AS ordered,
                m.id AS module_id,m.title,m.slug,o.status,o.provider,(coalesce(p.expires_at,b.expires_at)<=clock_timestamp()) AS expires,coalesce(p.is_test,b.is_test,true) AS is_test,
                o.total_kopecks AS total,i.unit_price_kopecks AS unit,i.qty,i.bound_domains AS domains,
                EXISTS(SELECT 1 FROM marketplace_activation_events a JOIN order_items ai ON ai.id=a.item_id WHERE ai.order_id=o.id AND ai.refunded_by IS NULL AND a.kind='grant' AND a.delivered_at IS NULL) AS activation_pending,
                EXISTS(SELECT 1 FROM marketplace_activation_events a JOIN order_items ai ON ai.id=a.item_id WHERE ai.order_id=o.id AND ai.refunded_by IS NULL AND a.kind='grant' AND a.delivered_at IS NOT NULL) AS activation_delivered,
                EXISTS(SELECT 1 FROM marketplace_activation_events a JOIN order_items ai ON ai.id=a.item_id WHERE ai.order_id=o.id AND ai.refunded_by IS NULL AND a.delivered_at IS NULL AND a.attempts>=3) AS activation_delayed,
                coalesce(o.paid_at, o.created_at)>now()-interval '10 minutes' AS within_poll_window,
                coalesce(p.refunded_kopecks,(SELECT sum(r.amount_kopecks)::bigint FROM npd_bank_refunds r WHERE r.order_id=o.id),0) AS refunded,
                coalesce(p.email,'') AS receipt_email,coalesce(p.smoke,false) AS smoke,
                o.fiscal_receipt_status AS receipt_status,p.terminal_public_id,coalesce(p.fiscal_source='npd_kkt',false) AS npd_kkt
         FROM orders o LEFT JOIN cloudpayments_orders p ON p.order_id=o.id
         LEFT JOIN business_orders b ON b.order_id=o.id
         JOIN order_items i ON i.order_id=o.id JOIN modules m ON m.id=i.module_id
         WHERE o.id=$1 AND o.buyer_id=$2 AND (p.order_id IS NOT NULL OR b.order_id IS NOT NULL) ORDER BY i.refunded_by IS NOT NULL,i.receipt_position LIMIT 1"
    ).bind(id).bind(buyer.id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let mut cart_lines:Vec<(String,String,String,i64,bool,Option<String>,String)>=sqlx::query_as(
        "SELECT m.title,m.slug,coalesce(i.bound_domains[1],''),i.line_total_kopecks,i.refunded_by IS NOT NULL,m.cover_url,coalesce(i.license_domains->0->>'test','') FROM order_items i JOIN modules m ON m.id=i.module_id WHERE i.order_id=$1 ORDER BY i.receipt_position")
        .bind(id).fetch_all(&state.db).await?;
    let domain_pairs=super::customer::domain_pairs(&state,buyer.id,Some(id)).await?;
    let view=result_view(&row.status,row.expires,row.checked,hint.payment.as_deref(),row.provider=="bank_invoice");
    let can_pay = matches!(view,"ready"|"unavailable") && row.provider=="cloudpayments" && row.status=="pending" && !row.expires
        && (!row.npd_kkt || super::npd::card_ready(&state))
        && payment_credentials(&state,row.npd_kkt,row.is_test,row.terminal_public_id.as_deref()).is_some()
        && (!row.smoke || smoke_target(&state,&row.slug,&buyer));
    if cart_lines.len()<2 && !can_pay {cart_lines.clear()}
    let cart_lines:Vec<_>=cart_lines.into_iter().map(|(title,slug,domain,sum,back,cover,test)|
        (title,slug,domain,Kopecks(sum),back,cover_path(cover),test)).collect();
    let paid = row.status == "paid" && !row.is_test;
    let invoice_fut = async {
        if row.provider != "bank_invoice" {
            return Ok::<Option<InvoiceDetails>, AppError>(None);
        }
        let (billing, received, reconciliation, reason, deadline, number, doc_status): (
            sqlx::types::Json<elba::Billing>,
            i64,
            String,
            String,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT b.billing_snapshot,b.amount_received,b.reconciliation,b.reconciliation_reason,
                    to_char(b.expires_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),d.document_number,d.status
             FROM business_orders b JOIN elba_documents d ON d.order_id=b.order_id AND d.kind='bill' WHERE b.order_id=$1",
        )
        .bind(id)
        .fetch_one(&state.db)
        .await?;
        let action = if !reason.is_empty() {
            reason
        } else if row.status == "cancelled" {
            "Счёт отменён.".into()
        } else {
            match doc_status.as_str() {
                "approval" => "Счёт ожидает подтверждения администратора.",
                "issued" if row.expires && row.status == "pending" => {
                    "Срок оплаты истёк. Если платёж уже отправлен, дождитесь сверки."
                }
                "issued" if row.status == "pending" => {
                    "Счёт выставлен. После поступления оплаты статус обновится."
                }
                "issued" => "",
                "review" | "failed" => "Бухгалтер проверяет счёт.",
                _ => "Готовим счёт.",
            }
            .into()
        };
        let bank = billing.0.bank;
        Ok(Some(InvoiceDetails {
            number,
            issuer: elba::ISSUER_NAME,
            inn: elba::ISSUER_INN,
            kpp: elba::ISSUER_KPP,
            bank: bank.name,
            account: bank.account,
            bik: bank.bik,
            correspondent: bank.correspondent,
            amount_received: (received > 0).then_some(Kopecks(received)),
            deadline,
            show_details: doc_status == "issued"
                && reconciliation != "review"
                && !row.expires
                && !row.is_test
                && row.status == "pending",
            action,
        }))
    };
    let docs_fut = async {
        let rows = sqlx::query_as::<_, (Uuid, String, bool)>(
            "SELECT id,kind,pdf IS NOT NULL FROM elba_documents WHERE order_id=$1 AND status='issued'
             AND (kind<>'bill' OR $2<>'cancelled') ORDER BY kind='bill' DESC,id",
        )
        .bind(id)
        .bind(&row.status)
        .fetch_all(&state.db)
        .await?;
        Ok::<Vec<(String, &'static str, bool)>, AppError>(
            rows.into_iter()
                .map(|(doc_id, kind, available)| {
                    (
                        doc_id.to_string(),
                        miropencart_templates::document_kind(&kind),
                        available,
                    )
                })
                .collect(),
        )
    };
    let receipts_fut = async {
        sqlx::query_as::<_, (String, String, String, bool, String, String)>(
            "SELECT kind,receipt_url,coalesce(document_number,''),source='mspos',coalesce(fiscal_number,''),coalesce(fiscal_sign,'') FROM cloudkassir_receipts
            WHERE order_id=$1 AND confirmed_at IS NOT NULL AND NOT $2 ORDER BY received_at",
        )
        .bind(id)
        .bind(row.is_test)
        .fetch_all(&state.db)
        .await
        .map(|rows| rows.into_iter().map(|(kind,url,fd,local,storage,fp)| {
            let url = if local { crate::services::receipt_mail::kontur_url(&storage,&fd,&fp) } else { url };
            (kind,url,fd)
        }).collect::<Vec<_>>())
        .map_err(AppError::from)
    };
    let files_fut = async {
        if paid && !cart_lines.is_empty(){
            let products:Vec<(Uuid,String)>=sqlx::query_as("SELECT DISTINCT i.module_id,m.title FROM order_items i JOIN modules m ON m.id=i.module_id WHERE i.order_id=$1 AND i.refunded_by IS NULL ORDER BY m.title")
                .bind(id).fetch_all(&state.db).await?;
            let ids=products.iter().map(|(id,_)|*id).collect::<Vec<_>>();
            let mut batch=super::downloads::available_for_modules(&state,&ids,Some(buyer.id)).await?;
            let mut list=Vec::new();
            for (module,title) in products {
                for mut file in batch.remove(&module).unwrap_or_default(){
                    file.label=format!("{title} · {}",file.label);
                    list.push(file);
                }
            }
            Ok(list)
        } else if paid {
            super::downloads::available(&state, row.module_id, false, Some(buyer.id)).await
        } else {
            Ok(Vec::new())
        }
    };
    let can_review_fut = async {
        if paid && !row.is_test && !row.smoke {
            super::reviews::can_review(&state, &row.slug, Some(buyer.id)).await
        } else {
            Ok(false)
        }
    };
    let (invoice, documents, receipts, files, can_review) =
        tokio::try_join!(invoice_fut, docs_fut, receipts_fut, files_fut, can_review_fut)?;
    let status = match view {
        "paid" if row.is_test => "Тестовая оплата подтверждена",
        "paid" if row.refunded>0 => "Частичный возврат",
        "paid" => "Заказ оплачен",
        "refunded" => "Выполнен полный возврат",
        "failed" => "Оплата отклонена",
        "expired" => "Срок ссылки истёк",
        "checking" => "Проверяем оплату",
        "unavailable" => "Не удалось открыть оплату",
        "invoice" => "Оплата по счёту",
        "ready" => "Ожидает оплаты",
        _ => "Заказ отменён",
    };
    let activation = if row.status != "paid" || row.is_test || row.domains.is_empty() {
        ""
    } else if row.activation_delayed {
        "Активация задерживается. Повторяем запрос автоматически."
    } else if row.activation_pending {
        "Запрос на активацию отправляется"
    } else if row.activation_delivered {
        "Домены активированы"
    } else {
        ""
    };
    let license_status = match (row.status.as_str(), row.is_test, files.is_empty()) {
        ("paid", true, _) => Some("Тестовая оплата сохранена. Доступ к лицензии не менялся."),
        ("paid", false, false) => Some("Лицензия в вашем кабинете. Архив доступен для скачивания."),
        ("paid", false, true) => {
            Some("Готовим архив лицензии. Если он не появился, напишите продавцу.")
        }
        ("refunded", false, _) => Some("Доступ к лицензии закрыт после полного возврата."),
        _ => None,
    };
    let receipt_pending = matches!(row.receipt_status.as_str(), "submitted" | "refund_submitted");
    let live_poll = row.within_poll_window
        && ((row.status == "pending" && !row.expires) || row.activation_pending || receipt_pending);
    let refunded = (row.refunded > 0).then_some(Kopecks(row.refunded));
    let review_url = can_review.then(|| {
        miropencart_templates::locale::path(&lang, &format!("/module/{}#section-reviews", row.slug))
    });
    if headers.contains_key("hx-request") {
        let mut response = visitor::no_store(HtmlTemplate(CloudOrderCardBlockTemplate {
        cart_lines,
            view, ordered: row.ordered,
            invoice,
            documents,
            id: id.to_string(),
            slug: row.slug,
            module_id: row.module_id.to_string(),
            title: row.title,
            status,
            can_pay, embedded:row.embedded,
            is_test: row.is_test,
            paid,
            live_poll,
            qty: row.qty,
            unit: Kopecks(row.unit),
            total: Kopecks(row.total),
            domain_pairs, domains: row.domains,
            activation,
            receipts,
            receipt_email: row.receipt_email,
            receipt_pending,
            smoke: row.smoke,
            files,
            license_status,
            review_url,
            refunded,
        }));
        crate::delivery::vary_hx_request(&mut response);
        return Ok(response);
    }
    let mut response = visitor::no_store(HtmlTemplate(CloudOrderTemplate {
        cart_lines,
            view, ordered: row.ordered,
        lang,
        invoice,
        documents,
        id: id.to_string(),
        slug: row.slug,
        module_id: row.module_id.to_string(),
        title: row.title,
        status,
        can_pay, embedded:row.embedded,
        is_test: row.is_test,
        paid,
        live_poll,
        qty: row.qty,
        unit: Kopecks(row.unit),
        total: Kopecks(row.total),
        domain_pairs, domains: row.domains,
        activation,
        receipts,
        receipt_email: row.receipt_email,
        receipt_pending,
        smoke: row.smoke,
        files,
        license_status,
        review_url,
        refunded,
    }));
    crate::delivery::vary_hx_request(&mut response);
    Ok(response)
}

pub async fn ws_order(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let buyer = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM orders WHERE id = $1 AND buyer_id = $2)",
    )
    .bind(id)
    .bind(buyer.id)
    .fetch_one(&state.db)
    .await?;
    if !owned {
        return Err(AppError::Forbidden);
    }
    let permit = state.chat_hub.acquire_slot().ok_or(AppError::Classified(
        StatusCode::SERVICE_UNAVAILABLE,
        "Сервер перегружен, автообновление заказа временно недоступно.",
        "order_ws_capacity",
    ))?;
    Ok(ws.max_message_size(1024).on_upgrade(move |socket| {
        serve_order_ws(socket, state, id, permit)
    }))
}

async fn serve_order_ws(
    mut socket: WebSocket,
    state: AppState,
    order_id: Uuid,
    _permit: tokio::sync::OwnedSemaphorePermit,
) {
    let mut sub = state.chat_hub.subscribe_order(order_id);
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_ticker.tick().await;
    let mut last_seen = tokio::time::Instant::now();

    loop {
        tokio::select! {
            ev = sub.recv() => {
                let outbound = match ev {
                    Ok(ref order_ev) => serde_json::to_string(order_ev).ok(),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        Some(json!({ "type": "status_changed" }).to_string())
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                if let Some(text) = outbound
                    && socket.send(WsMessage::Text(text.into())).await.is_err()
                {
                    break;
                }
            }
            _ = ping_ticker.tick() => {
                if last_seen.elapsed() > WS_PONG_TIMEOUT {
                    break;
                }
                if socket.send(WsMessage::Ping(Bytes::from_static(b"miro"))).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Pong(_))) => last_seen = tokio::time::Instant::now(),
                    Some(Ok(WsMessage::Ping(data))) => {
                        last_seen = tokio::time::Instant::now();
                        if socket.send(WsMessage::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    _ => { last_seen = tokio::time::Instant::now(); }
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}

#[derive(sqlx::FromRow)]
struct Invoice {
    embedded:bool,
    fiscal_source:String,
    amount: i64,
    title: String,
    email: String,
    fiscal: Value,
    payment_url: Option<String>,
    is_test: bool,
    payable: bool,
    terminal_public_id: Option<String>,
    smoke: bool,
    npd_kkt: bool,
    slug: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CloudResponse {
    success: bool,
    model: Option<CloudModel>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CloudModel {
    id: String,
    url: String,
}

// Own-register payments only need acquiring fields. Never serialize the stored receipt.
fn order_payload(invoice: &Invoice, id: Uuid, buyer: Uuid, base: &str, path: &str) -> Value {
    let mut payload = json!({
        "Amount": decimal(invoice.amount), "Currency": "RUB", "Description": invoice.title,
        "RequireConfirmation": false, "SendEmail": false, "InvoiceId": id, "AccountId": buyer,
        "OfferUri": format!("{base}/legal/offer"), "SuccessRedirectUrl": format!("{base}{path}?payment=success"),
        "FailRedirectUrl": format!("{base}{path}?payment=fail"),
    });
    if invoice.fiscal_source!="mspos" {
        payload["Email"] = json!(invoice.email);
        payload["JsonData"] = if invoice.npd_kkt { json!({}) } else { invoice.fiscal.clone() };
    }
    payload
}

fn widget_intent(invoice:&Invoice,id:Uuid,buyer:Uuid,public:&str)->Option<Value>{
    if !invoice.embedded || invoice.fiscal_source!="mspos" || !invoice.payable || invoice.npd_kkt
        || invoice.payment_url.is_some() || invoice.amount<=0 {return None}
    Some(json!({"publicTerminalId":public,"paymentSchema":"Single","currency":"RUB",
        "amount":decimal(invoice.amount),"description":invoice.title,"externalId":id,
        "userInfo":{"accountId":buyer},"skin":"modern","autoClose":3,
        "appearance":{"colors":{"primaryButtonColor":"#2449df","primaryHoverButtonColor":"#173bb6",
            "primaryButtonTextColor":"#ffffff","primaryButtonHoverTextColor":"#ffffff"}}}))
}

pub async fn pay_link(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let buyer = customer::current(&state, &headers)
        .await?
        .ok_or(AppError::Unauthorized)?;
    let invoice: Invoice = sqlx::query_as(
        "SELECT p.embedded,o.total_kopecks AS amount,CASE WHEN EXISTS(SELECT FROM order_items x WHERE x.order_id=o.id AND x.receipt_position=1) THEN 'Лицензии на модули Мир OpenCart' ELSE m.title END AS title,p.email,o.fiscal_receipt_payload AS fiscal,
                p.payment_url,p.is_test,(o.status='pending' AND p.checked_transaction_id IS NULL AND p.expires_at>clock_timestamp()) AS payable,
                p.terminal_public_id,p.smoke,p.fiscal_source,p.fiscal_source='npd_kkt' AS npd_kkt,m.slug
         FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
         JOIN order_items i ON i.order_id=o.id JOIN modules m ON m.id=i.module_id
         WHERE o.id=$1 AND o.buyer_id=$2"
    ).bind(id).bind(buyer.id).fetch_optional(&state.db).await?.ok_or(AppError::NotFound)?;
    let path = format!("/account/orders/{id}");
    let Some((public,secret))=payment_credentials(&state,invoice.npd_kkt,invoice.is_test,invoice.terminal_public_id.as_deref()) else {
        return Ok(visitor::no_store(Redirect::to(&path)));
    };
    if !invoice.is_test {
        let mut tx=state.db.begin().await?;
        if !super::sales::permits_order(&state,&mut tx,id).await? || !invoice.npd_kkt && super::mspos::mode(&mut tx,&state).await?!=invoice.fiscal_source {return Err(AppError::Forbidden)}
        tx.commit().await?;
    }
    if !invoice.payable || invoice.npd_kkt && !super::npd::card_ready(&state) || invoice.smoke && !smoke_target(&state,&invoice.slug,&buyer) {
        return Ok(visitor::no_store(Redirect::to(&path)));
    }
    if headers.contains_key("x-miro-widget") {
        let intent=widget_intent(&invoice,id,buyer.id,&public).ok_or(AppError::Forbidden)?;
        return Ok(visitor::no_store(Json(intent)));
    }
    if let Some(url) = invoice
        .payment_url
        .as_deref()
        .filter(|url| payment_url(url))
    {
        return Ok(visitor::no_store(Redirect::to(url)));
    }
    let base = state.config.primary_origin.as_str().trim_end_matches('/');
    let result: Result<CloudResponse,_> = async {
        state.http.post("https://api.cloudpayments.ru/orders/create")
            .basic_auth(public,Some(secret))
            .header("X-Request-ID",id.to_string())
            .json(&order_payload(&invoice, id, buyer.id, base, &path)).send().await?.error_for_status()?.json().await
    }.await;
    let Some(model) = result
        .ok()
        .filter(|r| r.success)
        .and_then(|r| r.model)
        .filter(|m| payment_url(&m.url))
    else {
        return Ok(visitor::no_store(Redirect::to(&format!("{path}?payment=unavailable"))));
    };
    sqlx::query(
        "UPDATE cloudpayments_orders SET payment_url=$2,provider_order_id=$3 WHERE order_id=$1",
    )
    .bind(id)
    .bind(&model.url)
    .bind(model.id)
    .execute(&state.db)
    .await?;
    Ok(visitor::no_store(Redirect::to(&model.url)))
}

pub(super) fn payment_credentials(state:&AppState,npd:bool,is_test:bool,terminal:Option<&str>)->Option<(String,String)> {
    if npd {
        return super::npd::acquiring(state).filter(|(id,_)|!is_test && state.config.primary_origin.scheme()=="https" && terminal==Some(id.as_str()));
    }
    (available(state) && is_test==(state.config.cloudpayments_mode=="test") && order_on_terminal(state,terminal))
        .then(||(state.config.cloudpayments_public_id.clone(),state.config.cloudpayments_api_secret.clone()))
}

pub(super) fn order_on_terminal(state: &AppState, public_id: Option<&str>) -> bool {
    public_id.is_none_or(|id| id == state.config.cloudpayments_public_id)
}

fn payment_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("orders.cloudpayments.ru")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
    })
}

pub(crate) fn authenticate(secret: &[u8], payload: &[u8], signature: &[u8]) -> bool {
    let Ok(tag) = STANDARD.decode(signature) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return false;
    };
    mac.update(payload);
    mac.verify_slice(&tag).is_ok()
}

#[derive(Clone,Copy)]
enum CallbackTerminal {
    Current,
    RetiredTest,
    Npd,
}

impl CallbackTerminal {
    fn accepts(self,state:&AppState,id:Option<&str>,is_test:bool)->bool {
        match self {
            Self::Current => order_on_terminal(state,id),
            Self::Npd => !is_test && super::npd::acquiring(state).is_some_and(|(public,_)|id==Some(public.as_str())),
            Self::RetiredTest => is_test && id==Some(state.config.cloudpayments_retired_test_public_id.as_str()),
        }
    }
}

fn callback_terminal(state:&AppState,headers:&HeaderMap,body:&[u8])->Result<CallbackTerminal,StatusCode> {
    let current=&state.config.cloudpayments_api_secret;
    let retired=&state.config.cloudpayments_retired_test_secret;
    let has_retired=secret_ready(retired) && secret_ready(&state.config.cloudpayments_retired_test_public_id);
    let pilot=super::npd::acquiring(state);
    if !secret_ready(current) && !has_retired && pilot.is_none() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let signature=headers.get("content-hmac").ok_or(StatusCode::FORBIDDEN)?.as_bytes();
    if secret_ready(current) && authenticate(current.as_bytes(),body,signature) {
        Ok(CallbackTerminal::Current)
    } else if has_retired && authenticate(retired.as_bytes(),body,signature) {
        Ok(CallbackTerminal::RetiredTest)
    } else if pilot.is_some_and(|(_,secret)|authenticate(secret.as_bytes(),body,signature)) {
        Ok(CallbackTerminal::Npd)
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

fn optional_webhook_uuid<'de,D:serde::Deserializer<'de>>(value:D)->Result<Option<Uuid>,D::Error> {
    let value = Option::<String>::deserialize(value)?;
    value.filter(|value| !value.is_empty()).map(|value| {
        value.parse().map_err(serde::de::Error::custom)
    }).transpose()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Notification {
    #[serde(default, deserialize_with = "optional_webhook_uuid")]
    pub(super) invoice_id: Option<Uuid>,
    #[serde(default, deserialize_with = "optional_webhook_uuid")]
    pub(super) account_id: Option<Uuid>,
    pub(super) amount: String,
    pub(super) currency: Option<String>,
    pub(super) test_mode: Option<String>,
    pub(super) status: Option<String>,
    pub(super) transaction_id: String,
    pub(super) payment_transaction_id: Option<String>,
    pub(super) operation_type: Option<String>,
    pub(super) date_time: Option<String>,
}

#[derive(sqlx::FromRow)]
struct NotificationOrder {
    fiscal_source:String,
    id: Uuid,
    buyer_id: Uuid,
    total_kopecks: i64,
    status: String,
    external_payment_id: Option<String>,
    is_test: bool,
    checked_transaction_id: Option<String>,
    refunded_kopecks: i64,
    promo_id: Option<Uuid>,
    terminal_public_id: Option<String>,
    npd_kkt:bool,
}

pub(super) fn transaction_id(input: &str) -> bool {
    !input.is_empty() && input.len() <= 20 && input.bytes().all(|b| b.is_ascii_digit())
}

pub async fn webhook(
    State(state): State<AppState>,
    Path(event): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    if !matches!(event.as_str(), "check" | "pay" | "fail" | "refund") {
        return Err(AppError::NotFound);
    }
    let terminal=match callback_terminal(&state,&headers,&body) {
        Ok(terminal)=>terminal,
        Err(status)=>return Ok(status.into_response()),
    };
    let payload: Notification = serde_urlencoded::from_bytes(&body)
        .map_err(|_| AppError::Classified(StatusCode::BAD_REQUEST,"Неверный формат уведомления","provider_payload"))?;
    let mut tx = state.db.begin().await?;
    if matches!(terminal,CallbackTerminal::Current)
        && let Some(code)=super::exchange_cards::notification(&state,&mut tx,&event,&payload).await? {
        if code==0 {
            tx.commit().await?;
            if event=="pay"||event=="refund" {state.cache.bump_exchange();}
        } else if event!="check" {return Ok(StatusCode::CONFLICT.into_response())}
        return Ok(Json(json!({"code":code})).into_response())
    }
    if (payload.invoice_id.is_some() || payload.payment_transaction_id.is_some()) && sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM subscription_invoices WHERE id=$1 OR (provider_tx_id=$2 AND provider='cloudpayments'))")
        .bind(payload.invoice_id).bind(&payload.payment_transaction_id).fetch_one(&mut *tx).await? {
        tx.rollback().await?;
        return super::subscriptions::cloudpayments_subscription_webhook(State(state),Path(event),headers,body).await
    }
    let code = handle_webhook(&state, &mut tx, &event, &payload, terminal).await?;
    if code != 0 {
        tracing::warn!(%event, code, "CloudPayments notification did not match the order");
    }
    if code == 0 {
        tx.commit().await?;
        if matches!(event.as_str(), "pay" | "fail" | "refund") {
            let row: Option<(Uuid, String, bool, String)> = sqlx::query_as(
                "SELECT o.id,
                        o.status,
                        coalesce(o.fiscal_receipt_status, '') IN ('submitted', 'pending', 'refund_submitted') AS receipt_pending,
                        coalesce((
                            SELECT e.kind
                            FROM marketplace_activation_events e
                            JOIN order_items i ON i.id = e.item_id
                            WHERE i.order_id = o.id
                            ORDER BY e.id DESC
                            LIMIT 1
                        ), '') AS activation
                 FROM orders o
                 WHERE o.provider = 'cloudpayments'
                   AND (o.id = $1 OR ($1 IS NULL AND $2::text IS NOT NULL AND o.external_payment_id = $2))
                 LIMIT 1",
            )
            .bind(payload.invoice_id)
            .bind(payload.payment_transaction_id.as_deref())
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
            if let Some((oid, status, receipt_pending, activation)) = row {
                let paid = status == "paid";
                state.chat_hub.publish_order(
                    oid,
                    OrderEvent::StatusChanged {
                        order_id: oid.to_string(),
                        status,
                        paid,
                        receipt_pending,
                        activation,
                    },
                );
            }
        }
    }
    if code != 0 && event != "check" {
        let mut res=StatusCode::CONFLICT.into_response();res.extensions_mut().insert(crate::monitor::Cause("provider_payload"));return Ok(res);
    }
    let mut response = Json(json!({"code":code})).into_response();
    if code != 0 { response.extensions_mut().insert(crate::monitor::Cause("check_refused")); }
    Ok(response)
}

async fn lock_notification_order(tx:&mut Transaction<'_,Postgres>,invoice:Option<Uuid>,original:Option<&str>)
    ->Result<Option<NotificationOrder>,AppError>{
    let order: Option<NotificationOrder> = sqlx::query_as(
        "SELECT o.id,o.buyer_id,o.total_kopecks,o.status,o.external_payment_id,p.is_test,
                p.checked_transaction_id,p.refunded_kopecks,p.promo_id,p.terminal_public_id,p.fiscal_source,p.fiscal_source='npd_kkt' AS npd_kkt
         FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id WHERE o.provider='cloudpayments'
           AND (o.id=$1 OR ($1 IS NULL AND $2::text IS NOT NULL AND o.external_payment_id=$2))
         FOR UPDATE OF o,p"
    ).bind(invoice).bind(original).fetch_optional(&mut **tx).await?;
    Ok(order)
}

pub(super) async fn settle_verified(state:&AppState,tx:&mut Transaction<'_,Postgres>,oid:Uuid,
    id:&str,value:i64,at:&str)->Result<bool,AppError>{
    let Some(order)=lock_notification_order(tx,Some(oid),None).await? else{return Ok(false)};
    Ok(refund(state,tx,order,id,value,Some(at)).await?==0)
}

async fn handle_webhook(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    event: &str,
    notice: &Notification,
    terminal: CallbackTerminal,
) -> Result<u8, AppError> {
    let invalid = || AppError::Classified(StatusCode::BAD_REQUEST,"Неверные данные уведомления","provider_payload");
    if !transaction_id(&notice.transaction_id) {
        return Err(invalid());
    }
    let amount = super::seller_products::amount(&notice.amount)
        .filter(|amount| *amount > 0)
        .ok_or_else(invalid)?;
    let original = notice
        .payment_transaction_id
        .as_deref()
        .filter(|id| transaction_id(id));
    let order=lock_notification_order(tx,notice.invoice_id,if event=="refund" {original} else {None}).await?;
    let Some(order) = order else {
        return Ok(10);
    };
    if order.npd_kkt!=matches!(terminal,CallbackTerminal::Npd) || !terminal.accepts(state,order.terminal_public_id.as_deref(),order.is_test) {
        return Ok(13);
    }
    if (event != "refund" || notice.account_id.is_some())
        && notice.account_id != Some(order.buyer_id)
    {
        return Ok(11);
    }
    if event == "refund" {
        if original != order.external_payment_id.as_deref()
            || original.is_none()
            || notice.operation_type.as_deref() != Some("Refund")
            || notice.currency.as_deref().is_some_and(|c| !c.is_empty() && c != "RUB")
            || notice.test_mode.as_deref().is_some_and(|mode| !mode.is_empty() && mode != if order.is_test {"1"} else {"0"})
        {
            return Ok(13);
        }
        return refund(state,tx, order, &notice.transaction_id, amount,notice.date_time.as_deref()).await;
    }
    if notice.currency.as_deref() != Some("RUB") || order.total_kopecks != amount {
        return Ok(12);
    }
    let expected_mode = if order.is_test { "1" } else { "0" };
    if notice.test_mode.as_deref() != Some(expected_mode)
        || notice.operation_type.as_deref() != Some("Payment")
    {
        return Ok(13);
    }
    if event == "check" {
        if !order.is_test && !super::sales::permits_order(state,tx,order.id).await? {return Ok(13)}
        if !order.is_test && !order.npd_kkt && super::mspos::mode(tx,state).await
            .map_or(true,|mode| mode!=order.fiscal_source) {return Ok(13)}
        if order.status != "pending" {
            return Ok(13);
        }
        if let Some(promo) = order.promo_id {
            sqlx::query("SELECT id FROM module_promo_codes WHERE id=$1 FOR UPDATE")
                .bind(promo)
                .execute(&mut **tx)
                .await?;
        }
        let in_time: bool = sqlx::query_scalar(
            "SELECT expires_at>clock_timestamp() FROM cloudpayments_orders WHERE order_id=$1",
        )
        .bind(order.id)
        .fetch_one(&mut **tx)
        .await?;
        if order.checked_transaction_id.as_deref() == Some(&notice.transaction_id) {
            return Ok(0);
        }
        if order.checked_transaction_id.is_some() {
            return Ok(13);
        }
        if order.npd_kkt {
            let seller:Uuid=sqlx::query_scalar("SELECT s.user_id FROM npd_orders n JOIN npd_pilots p ON p.id=n.pilot_id
                JOIN seller_profiles s ON s.user_id=p.seller_id WHERE n.order_id=$1 FOR UPDATE OF s")
                .bind(order.id).fetch_one(&mut **tx).await?;
            let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM npd_orders n JOIN npd_pilots p ON p.id=n.pilot_id
                    WHERE n.order_id=$1 AND p.closed_at IS NULL FOR SHARE OF p)
                AND EXISTS(SELECT FROM seller_profiles WHERE user_id=$2 AND tax_regime='npd'
                       AND selling_state IN ('active','grace_period'))
                AND commerce_allowed($2,0)")
                .bind(order.id).bind(seller).fetch_one(&mut **tx).await?;
            if !allowed || !super::npd::kkt_ready() {return Ok(13);}
        }
        if !in_time {
            return Ok(20);
        }
        sqlx::query("UPDATE cloudpayments_orders SET checked_at=clock_timestamp(),checked_transaction_id=$2 WHERE order_id=$1")
            .bind(order.id).bind(&notice.transaction_id).execute(&mut **tx).await?;
        return Ok(0);
    }
    if event == "fail" {
        if order.status == "pending"
            && order
                .checked_transaction_id
                .as_ref()
                .is_none_or(|t| t == &notice.transaction_id)
        {
            sqlx::query("UPDATE orders SET status='failed' WHERE id=$1")
                .bind(order.id)
                .execute(&mut **tx)
                .await?;
            sqlx::query("UPDATE cloudpayments_orders SET smoke_released=true WHERE order_id=$1 AND smoke")
                .bind(order.id).execute(&mut **tx).await?;

        }
        return Ok(0);
    }
    if notice.status.as_deref() != Some("Completed")
        || order.checked_transaction_id.as_deref() != Some(&notice.transaction_id)
    {
        return Ok(13);
    }
    if matches!(order.status.as_str(), "paid" | "refunded")
        && order.external_payment_id.as_deref() == Some(&notice.transaction_id)
    {
        return Ok(0);
    }
    if order.status != "pending" {
        return Ok(13);
    }
    complete_payment(state,tx,order.id,&notice.transaction_id,order.is_test,"submitted").await?;
    if order.fiscal_source=="mspos" {super::mspos::queue(tx,order.id,None).await?;}
    super::npd::payment(tx,order.id,&notice.transaction_id,notice.date_time.as_deref()).await?;
    reconcile_receipts(tx,order.id).await?;
    Ok(0)
}

pub(crate) async fn complete_payment(
    state:&AppState, tx:&mut Transaction<'_,Postgres>, order_id:Uuid, reference:&str,
    is_test:bool, fiscal:&str,
) -> Result<(), AppError> {
    let changed: Option<(Uuid, i64, Option<Uuid>)> = sqlx::query_as(
        "UPDATE orders SET status='paid',external_payment_id=$2,paid_at=now(),fiscal_receipt_status=$3
         WHERE id=$1 AND status='pending' RETURNING buyer_id,total_kopecks,referral_user_id")
        .bind(order_id).bind(reference).bind(if is_test {"test"} else {fiscal})
        .fetch_optional(&mut **tx).await?;
    let Some((buyer_id, gross, partner))=changed else {return Ok(());};
    if !is_test {
        if partner.is_some() {
            crate::services::commerce_plus::accrue_partner_reward_tx(tx,order_id,gross,buyer_id).await?;
        }
        let hold_days = state.config.default_hold_days.clamp(0, 365) as i32;
        sqlx::query(
            "INSERT INTO ledger_entries(user_id,order_id,entry_type,amount_kopecks,available_after,idempotency_key)
             SELECT l.user_id,i.order_id,l.kind,l.amount,now()+make_interval(days=>l.hold),
                    i.id::text || ':' || l.kind
             FROM order_items i CROSS JOIN LATERAL
              (SELECT NULL::uuid AS user_id, 'order_gross' AS kind, i.line_total_kopecks AS amount, 0 AS hold
               UNION ALL
               SELECT NULL::uuid, 'direct_sale_revenue', i.line_total_kopecks, 0
               WHERE i.sale_legal_model = 'direct_platform'
               UNION ALL
               SELECT NULL::uuid, CASE WHEN i.sale_legal_model='legacy' THEN 'platform_fee_15pct' ELSE 'platform_fee' END, i.platform_fee_kopecks, 0
               WHERE i.sale_legal_model <> 'direct_platform'
               UNION ALL
               SELECT i.seller_id, 'seller_pending_credit', i.seller_net_kopecks, $2
               WHERE i.sale_legal_model <> 'direct_platform') l
             WHERE i.order_id=$1 ON CONFLICT(idempotency_key) DO NOTHING"
        ).bind(order_id).bind(hold_days).execute(&mut **tx).await?;
        sqlx::query("UPDATE modules m SET sales_count=sales_count+i.qty FROM (SELECT module_id,sum(qty)::int qty FROM order_items WHERE order_id=$1 GROUP BY module_id) i WHERE m.id=i.module_id")
            .bind(order_id).execute(&mut **tx).await?;
        crate::services::licensing_hub::issue_paid_grants(tx,order_id).await?;
        activation_events(state,tx, order_id, "grant").await?;
        crate::services::seller_integrations::record_purchase(tx, order_id,
            crate::services::seller_integrations::PurchaseEvent::Paid).await?;
        crate::services::author_notifications::enqueue_order_paid_tx(tx, order_id).await?;
        crate::services::notifications_hub::enqueue_order_paid_tx(tx, order_id).await?;
        crate::services::web_push::wake_worker();
    }
    Ok(())
}

pub(super) async fn activation_events(
    state:&AppState,
    tx: &mut Transaction<'_, Postgres>,
    order: Uuid,
    kind: &str,
) -> sqlx::Result<()> {
    let test_skus:Vec<_>=state.config.activation_issuers.iter().filter(|(_,issuer)|issuer.test_domains)
        .map(|(sku,_)|sku.as_str()).collect();
    sqlx::query(
        "INSERT INTO marketplace_activation_events(item_id,domain,kind)
         SELECT i.id,d.domain,$2 FROM order_items i JOIN modules m ON m.id=i.module_id
         CROSS JOIN LATERAL (
           SELECT unnest(i.bound_domains) AS domain UNION
           SELECT pair->>'test' FROM jsonb_array_elements(i.license_domains) pair
           WHERE m.activation_sku=ANY($3) OR $2='revoke'
         ) d WHERE i.order_id=$1 AND m.activation_sku IS NOT NULL AND d.domain IS NOT NULL
         ON CONFLICT DO NOTHING",
    ).bind(order).bind(kind).bind(test_skus).execute(&mut **tx).await?;
    Ok(())
}

async fn refund(
    state:&AppState,
    tx: &mut Transaction<'_, Postgres>,
    order: NotificationOrder,
    transaction: &str,
    amount: i64,
    occurred_at: Option<&str>,
) -> Result<u8, AppError> {
    let previous: Option<(Uuid, i64)> = sqlx::query_as(
        "SELECT order_id,amount_kopecks FROM cloudpayments_refunds WHERE transaction_id=$1",
    )
    .bind(transaction)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((id, old_amount)) = previous {
        return Ok(if id == order.id && old_amount == amount {
            0
        } else {
            13
        });
    }
    let sum = order
        .refunded_kopecks
        .checked_add(amount)
        .filter(|v| *v <= order.total_kopecks);
    let Some(sum) = sum.filter(|_| order.status == "paid") else {
        return Ok(13);
    };
    let multi:bool=sqlx::query_scalar("SELECT count(*)>1 FROM order_items WHERE order_id=$1").bind(order.id).fetch_one(&mut **tx).await?;
    if multi && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM cloudpayments_refund_requests
        WHERE order_id=$1 AND transaction_id=$2 AND amount_kopecks=$3 AND prior_refunded_kopecks=$4
        AND status IN ('sent','review') AND cardinality(selected_items)>0)")
        .bind(order.id).bind(transaction).bind(amount).bind(order.refunded_kopecks).fetch_one(&mut **tx).await? {
        return Ok(13)
    }
    sqlx::query("INSERT INTO cloudpayments_refunds(transaction_id,order_id,amount_kopecks,occurred_at) VALUES($1,$2,$3,$4::text::timestamptz)")
        .bind(transaction).bind(order.id).bind(amount).bind(super::npd::provider_time(occurred_at)).execute(&mut **tx).await?;
    sqlx::query("UPDATE cloudpayments_orders SET refunded_kopecks=$2 WHERE order_id=$1")
        .bind(order.id)
        .bind(sum)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE cloudpayments_refund_requests SET status='confirmed',transaction_id=$4,updated_at=now()
         WHERE order_id=$1 AND prior_refunded_kopecks=$2 AND amount_kopecks=$3
           AND status IN ('sending','sent','review') AND (transaction_id IS NULL OR transaction_id=$4)",
    ).bind(order.id).bind(order.refunded_kopecks).bind(amount).bind(transaction).execute(&mut **tx).await?;
    if !order.is_test {
        sqlx::query("UPDATE business_orders SET reconciliation='review',
                      reconciliation_reason='Получен возврат CloudPayments. Проверьте закрывающие документы.'
                      WHERE order_id=$1").bind(order.id).execute(&mut **tx).await?;
        sqlx::query("UPDATE elba_documents SET status='cancelled',updated_at=now(),
                       detail='Возврат получен. Проверьте закрывающие документы.'
                     WHERE order_id=$1 AND kind<>'bill' AND status IN ('queued','approval','failed')")
            .bind(order.id).execute(&mut **tx).await?;
    }
    if multi {
        if order.is_test || order.fiscal_source!="mspos"{return Err(AppError::Forbidden)}
        super::basket::reverse(tx,order.id,transaction,amount).await?;
    }
    if sum == order.total_kopecks {
        sqlx::query("UPDATE orders SET status='refunded',fiscal_receipt_status='refund_submitted' WHERE id=$1")
            .bind(order.id).execute(&mut **tx).await?;
        if !order.is_test && !multi {
            activation_events(state,tx, order.id, "revoke").await?;
            sqlx::query("UPDATE modules m SET sales_count=greatest(0,sales_count-i.qty) FROM (SELECT module_id,sum(qty)::int qty FROM order_items WHERE order_id=$1 GROUP BY module_id) i WHERE m.id=i.module_id")
                .bind(order.id).execute(&mut **tx).await?;
        }
    }
    if !order.is_test && !multi {
        let sale_legal_model:String=sqlx::query_scalar("SELECT sale_legal_model FROM order_items WHERE order_id=$1")
            .bind(order.id).fetch_one(&mut **tx).await?;
        if sale_legal_model == "direct_platform" {
            sqlx::query(
                "INSERT INTO ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key)
                 VALUES (NULL::uuid,$1,'refund_debit',-$2::bigint,'cloud-refund:'||$3||':direct')
                 ON CONFLICT (idempotency_key) DO NOTHING",
            )
            .bind(order.id)
            .bind(amount)
            .bind(transaction)
            .execute(&mut **tx)
            .await?;
            crate::services::seller_integrations::record_purchase(
                tx,
                order.id,
                crate::services::seller_integrations::PurchaseEvent::Refunded {
                    reference: transaction,
                    amount,
                    seller_debit: 0,
                    full: sum == order.total_kopecks,
                },
            )
            .await?;
        } else {
            apply_agent_refund(tx,order.id,&format!("cloud-refund:{transaction}"),amount,order.refunded_kopecks,sum,order.total_kopecks).await?;
        }
    }
    if order.fiscal_source=="mspos" {super::mspos::queue(tx,order.id,Some((transaction,amount))).await?;}
    super::npd::queue_check(tx,order.id,&format!("cloud:{transaction}"),"IncomeReturn",Some(amount)).await?;
    reconcile_receipts(tx,order.id).await?;
    Ok(0)
}

pub(super) async fn apply_agent_refund(
    tx:&mut Transaction<'_,Postgres>,order:Uuid,reference:&str,amount:i64,previous:i64,sum:i64,total:i64,
)->Result<(),AppError>{
    let (bps,gross,booked):(i16,i64,i64)=sqlx::query_as(
        "SELECT applied_fee_bps,line_total_kopecks,platform_fee_kopecks FROM order_items WHERE order_id=$1")
        .bind(order).fetch_one(&mut **tx).await?;
    let cumulative_fee=|value:i64| {
        if value>=gross { booked }
        else { ((i128::from(value)*i128::from(bps)/10_000) as i64).min(booked) }
    };
    let seller_debit=amount-(cumulative_fee(sum)-cumulative_fee(previous));
    sqlx::query("INSERT INTO ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key)
        SELECT l.owner,i.order_id,'refund_debit',l.amount,$2||':'||l.kind FROM order_items i
        CROSS JOIN LATERAL (VALUES (i.seller_id,-$3::bigint,'seller'),(NULL::uuid,-$4::bigint,'platform')) l(owner,amount,kind)
        WHERE i.order_id=$1 ON CONFLICT (idempotency_key) DO NOTHING")
        .bind(order).bind(reference).bind(seller_debit).bind(amount-seller_debit).execute(&mut **tx).await?;
    crate::services::seller_integrations::record_purchase(tx,order,
        crate::services::seller_integrations::PurchaseEvent::Refunded {
            reference:reference.strip_prefix("cloud-refund:").unwrap_or(reference),amount,seller_debit,full:sum==total,
        }).await
}

const REF_TTL: i64 = 30 * 24 * 3600;

pub(super) fn sign_author_cookie(key: &[u8], seller: Uuid, code: &str, now: i64) -> Option<String> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let payload = format!("{code}.{now}");
    let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    mac.update(seller.as_bytes());
    mac.update(payload.as_bytes());
    Some(format!("{payload}.{}",URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())))
}

fn verify_author_cookie<'a>(key: &[u8], seller: Uuid, raw: &'a str, now: i64) -> Option<&'a str> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let (payload, tag) = raw.rsplit_once('.')?;
    let (code, timestamp) = payload.split_once('.')?;
    let age = now.checked_sub(timestamp.parse::<i64>().ok()?)?;
    if !(0..REF_TTL).contains(&age) { return None; }
    let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    mac.update(seller.as_bytes());
    mac.update(payload.as_bytes());
    mac.verify_slice(&URL_SAFE_NO_PAD.decode(tag).ok()?).ok()?;
    Some(code)
}

/// A staff rate includes the sublicense surcharge. Direct sales have no seller settlement.
fn fixed_sale_fee(legal_model: &str, staff_rate: Option<i16>) -> Option<i16> {
    if legal_model == "direct_platform" { Some(0) } else { staff_rate }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn author_ref_must_be_signed_recent_and_for_this_seller() {
        let seller=Uuid::now_v7();
        let k=[3;32];
        let cookie=sign_author_cookie(&k,seller,"author-code",900).unwrap();
        assert_eq!(verify_author_cookie(&k,seller,&cookie,910),Some("author-code"));
        assert!(verify_author_cookie(&k,seller,"author-code",910).is_none());
        assert!(verify_author_cookie(&k,seller,&cookie,900+REF_TTL).is_none());
        assert!(verify_author_cookie(&k,seller,&cookie,899).is_none());
        assert!(verify_author_cookie(&k,Uuid::now_v7(),&cookie,910).is_none());
        assert!(verify_author_cookie(&k,seller,&cookie.replace("author-", "other-"),910).is_none());
    }
    #[test]
    fn browser_cannot_confirm_payment_or_override_refund() {
        for hint in [Some("success"),Some("fail"),Some("unavailable"),None] {
            assert_eq!(result_view("pending",false,true,hint,false),"checking");
            assert_eq!(result_view("paid",false,true,hint,false),"paid");
            assert_eq!(result_view("refunded",false,true,hint,false),"refunded");
            assert_eq!(result_view("failed",false,false,hint,false),"failed");
            assert_eq!(result_view("pending",true,false,hint,false),"expired");
            assert_eq!(result_view("pending",false,false,hint,true),"invoice");
        }
        assert_eq!(result_view("pending",false,false,Some("success"),false),"checking");
        assert_eq!(result_view("pending",false,false,None,false),"ready");
    }

    #[test]
    fn catalog_input(){
        assert!(valid_item("Т-Банк Эквайринг") && valid_contact("user+b@shop.ru"));
        assert!(!valid_item(" test\n") && !valid_item(&"а".repeat(110)));
        assert!(!valid_contact("user@.@a.com") && !valid_contact("test@локальный.рф"));
    }
    #[test]
    fn mspos_order_is_acquiring_only() {
        let mut order = Invoice {
            embedded:true,
            fiscal_source:"mspos".into(), amount: 1000, title: "Модуль".into(), email: "private@example.org".into(),
            fiscal: json!({"cloudpayments":{"customerReceipt":{"Items":["private"]}}}),
            payment_url: None, is_test: false, payable: true, terminal_public_id: None,
            smoke: true, npd_kkt: false, slug: "store-contact-schema".into(),
        };
        let build = |invoice: &Invoice| order_payload(invoice, Uuid::nil(), Uuid::nil(), "https://example.org", "/order");
        let body = build(&order);
        assert_eq!(body.as_object().unwrap().len(), 10);
        assert_eq!(body["Amount"], json!(10.0));
        assert_eq!(body["SendEmail"], false);
        let widget=widget_intent(&order,Uuid::nil(),Uuid::nil(),"test").unwrap();
        assert_eq!(widget["amount"],10.0);
        assert!((3..=10).contains(&widget["autoClose"].as_i64().unwrap()));
        assert!(widget.get("receipt").is_none() && !widget.to_string().contains("private"));
        order.embedded=false;
        assert!(widget_intent(&order,Uuid::nil(),Uuid::nil(),"test").is_none());
        assert_eq!(body["SuccessRedirectUrl"],"https://example.org/order?payment=success");
        assert_eq!(body["FailRedirectUrl"],"https://example.org/order?payment=fail");
        assert!(body.get("JsonData").is_none() && body.get("Email").is_none());
        assert!(!body.to_string().contains("private"));
        order.fiscal_source="cloud_checks".into();
        assert_eq!(build(&order)["JsonData"], order.fiscal);
        order.fiscal_source="cloud_kassir_own_kkt".into();
        assert_eq!(build(&order)["JsonData"], order.fiscal);
        order.npd_kkt = true;
        assert_eq!(build(&order)["JsonData"], json!({}));
    }

    #[test]
    fn personal_fee_applies_to_agent_and_sublicense_sales() {
        for model in ["agent", "sublicense_platform"] {
            assert_eq!(super::fixed_sale_fee(model, None), None);
            assert_eq!(super::fixed_sale_fee(model, Some(0)), Some(0));
            assert_eq!(super::fixed_sale_fee(model, Some(725)), Some(725));
        }
        assert_eq!(super::fixed_sale_fee("direct_platform", Some(725)), Some(0));
    }
    #[test]
    fn checkout_domains_are_unique_and_canonical() {
        assert_eq!(
            ordered_domains("https://www.Магазин.рф/\nshop.example", 2).unwrap(),
            ["xn--80aairftm.xn--p1ai", "shop.example"]
        );
        assert!(ordered_domains("www.shop.example\nshop.example", 2).is_err());
        assert!(ordered_domains("https://shop.example/path", 1).is_err());
        assert!(ordered_domains("127.0.0.1", 1).is_err());
    }
    #[test]
    fn cloud_signs_form_encoding() {
        let bytes = b"Amount=490.00&AccountId=x&Description=one+two";
        let mut mac = Hmac::<Sha256>::new_from_slice(b"fixture").unwrap();
        mac.update(bytes);
        let sig = STANDARD.encode(mac.finalize().into_bytes());
        assert!(authenticate(b"fixture", bytes, sig.as_bytes()));
        assert!(!authenticate(b"fixture", b"Amount=900.00", sig.as_bytes()));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct FiscalNotice {
    pub(super) id: String,
    #[serde(default, deserialize_with = "optional_webhook_uuid")]
    pub(super) invoice_id: Option<Uuid>,
    #[serde(default, deserialize_with = "optional_webhook_uuid")]
    pub(super) account_id: Option<Uuid>,
    pub(super) transaction_id: Option<String>,
    #[serde(rename = "Type")]
    pub(super) kind: String,
    pub(super) amount: String,
    pub(super) inn: Option<String>,
    pub(super) fiscal_number: String,
    pub(super) document_number: String,
    pub(super) fiscal_sign: String,
    pub(super) url: String,
}

pub async fn cloud_checks_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    let terminal=match callback_terminal(&state,&headers,&body) {
        Ok(terminal)=>terminal,
        Err(status)=>return Ok(status.into_response()),
    };
    receive_receipt(&state, &body, "cloud_checks", Some(terminal)).await
}

pub async fn fiscal_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    let secret=&state.config.cloudkassir_api_secret;
    if !secret_ready(secret) {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    }
    if !headers.get("content-hmac").is_some_and(|sig| authenticate(secret.as_bytes(), &body, sig.as_bytes())) {
        return Err(AppError::Forbidden);
    }
    receive_receipt(&state, &body, "cloud_kassir_own_kkt", None).await
}

async fn receive_receipt(
    state: &AppState,
    body: &[u8],
    source: &str,
    terminal: Option<CallbackTerminal>,
) -> Result<Response, AppError> {
    let invalid = || AppError::Classified(StatusCode::BAD_REQUEST,"Неверные данные уведомления о чеке","provider_payload");
    let mut notice: FiscalNotice = serde_urlencoded::from_bytes(body).map_err(|_| invalid())?;
    notice.transaction_id = notice.transaction_id.filter(|value| !value.is_empty());
    let amount = super::seller_products::amount(&notice.amount).filter(|v| *v > 0).ok_or_else(invalid)?;
    if !matches!(notice.kind.as_str(), "Income" | "IncomeReturn")
        || notice.id.len() > 120 || notice.id.is_empty()
        || notice.url.len() > 1000
        || !url::Url::parse(&notice.url).is_ok_and(|url| {
            url.scheme() == "https" && url.has_host() && url.username().is_empty() && url.password().is_none()
        })
        || [&notice.fiscal_number,&notice.document_number,&notice.fiscal_sign].into_iter().any(|value| !transaction_id(value))
        || notice.transaction_id.as_deref().is_some_and(|value| !transaction_id(value))
    {
        return Err(invalid());
    }

    let mut tx = state.db.begin().await?;
    let matched: Option<(Uuid,Uuid,i64,Option<String>,bool)> = sqlx::query_as(
        "SELECT o.id,o.buyer_id,o.total_kopecks,p.terminal_public_id,p.is_test
         FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
         WHERE p.fiscal_source=$3 AND (o.id=$1 OR ($1 IS NULL AND $2::text IS NOT NULL AND (
           o.external_payment_id=$2 OR p.checked_transaction_id=$2 OR EXISTS (
             SELECT 1 FROM cloudpayments_refunds f WHERE f.order_id=o.id AND f.transaction_id=$2)
         ))) FOR UPDATE OF o,p",
    ).bind(notice.invoice_id).bind(&notice.transaction_id).bind(source).fetch_optional(&mut *tx).await?;
    let Some((order,buyer,total,public_id,is_test)) = matched else {
        return Err(AppError::NotFound);
    };
    if terminal.is_some_and(|terminal| !terminal.accepts(state,public_id.as_deref(),is_test))
        || notice.account_id.is_some_and(|id| id != buyer)
        || (notice.kind=="Income" && amount!=total) || amount>total
    {
        return Ok(StatusCode::CONFLICT.into_response());
    }
    let duplicate: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM cloudkassir_receipts
         WHERE id=$1 OR (order_id=$2 AND kind=$3 AND amount_kopecks=$4 AND fiscal_number=$5 AND document_number=$6 AND fiscal_sign=$7))",
    ).bind(&notice.id).bind(order).bind(&notice.kind).bind(amount)
        .bind(&notice.fiscal_number).bind(&notice.document_number).bind(&notice.fiscal_sign).fetch_one(&mut *tx).await?;
    if duplicate {
        let same: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM cloudkassir_receipts WHERE order_id=$1 AND kind=$2 AND amount_kopecks=$3
             AND fiscal_number=$4 AND document_number=$5 AND fiscal_sign=$6 AND source=$7
             AND (transaction_id IS NULL OR transaction_id IS NOT DISTINCT FROM $8))",
        ).bind(order).bind(&notice.kind).bind(amount)
            .bind(&notice.fiscal_number).bind(&notice.document_number).bind(&notice.fiscal_sign)
            .bind(source).bind(&notice.transaction_id).fetch_one(&mut *tx).await?;
        if !same {
            return Ok(StatusCode::CONFLICT.into_response());
        }
    } else {
        let inserted = sqlx::query(
            "INSERT INTO cloudkassir_receipts(id,order_id,kind,amount_kopecks,fiscal_number,document_number,fiscal_sign,receipt_url,source,transaction_id)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT(id) DO NOTHING",
        ).bind(&notice.id).bind(order).bind(&notice.kind).bind(amount)
            .bind(&notice.fiscal_number).bind(&notice.document_number).bind(&notice.fiscal_sign)
            .bind(&notice.url).bind(source).bind(&notice.transaction_id).execute(&mut *tx).await?;
        if inserted.rows_affected()==0 {
            return Ok(StatusCode::CONFLICT.into_response());
        }
    }
    reconcile_receipts(&mut tx,order).await?;
    tx.commit().await?;
    if let Ok(Some((status, receipt_pending, activation))) = sqlx::query_as::<_, (String, bool, String)>(
        "SELECT o.status,
                coalesce(o.fiscal_receipt_status, '') IN ('submitted', 'pending', 'refund_submitted'),
                coalesce((
                    SELECT e.kind
                    FROM marketplace_activation_events e
                    JOIN order_items i ON i.id = e.item_id
                    WHERE i.order_id = o.id
                    ORDER BY e.id DESC
                    LIMIT 1
                ), '')
         FROM orders o
         WHERE o.id = $1",
    )
    .bind(order)
    .fetch_optional(&state.db)
    .await
    {
        let paid = status == "paid";
        state.chat_hub.publish_order(
            order,
            OrderEvent::StatusChanged {
                order_id: order.to_string(),
                status,
                paid,
                receipt_pending,
                activation,
            },
        );
    }
    Ok(Json(json!({"code":0})).into_response())
}

pub(super) async fn reconcile_receipts(tx: &mut Transaction<'_,Postgres>, order: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "WITH income AS (
           SELECT r.id FROM cloudkassir_receipts r JOIN orders o ON o.id=r.order_id
           WHERE r.order_id=$1 AND r.kind='Income' AND r.confirmed_at IS NULL
             AND o.status IN ('paid','refunded') AND r.amount_kopecks=o.total_kopecks
             AND (r.transaction_id IS NULL OR r.transaction_id=o.external_payment_id)
             AND NOT EXISTS (SELECT 1 FROM cloudkassir_receipts seen
                 WHERE seen.order_id=$1 AND seen.kind='Income' AND seen.confirmed_at IS NOT NULL)
           ORDER BY r.received_at,r.id LIMIT 1
        )
        UPDATE cloudkassir_receipts SET confirmed_at=now() FROM income WHERE cloudkassir_receipts.id=income.id",
    ).bind(order).execute(&mut **tx).await?;
    let pending: Vec<(String,Option<String>,i64)> = sqlx::query_as(
        "SELECT r.id,r.transaction_id,r.amount_kopecks FROM cloudkassir_receipts r
         WHERE r.order_id=$1 AND r.kind='IncomeReturn' AND r.confirmed_at IS NULL
         ORDER BY r.transaction_id IS NULL,r.received_at,r.id",
    ).bind(order).fetch_all(&mut **tx).await?;
    for (id,transaction,amount) in pending {
        sqlx::query(
            "WITH matched AS (
                SELECT f.transaction_id FROM cloudpayments_refunds f JOIN orders o ON o.id=f.order_id
                WHERE f.order_id=$1 AND f.amount_kopecks=$3 AND (
                    $2::text IS NULL OR $2=f.transaction_id OR $2=o.external_payment_id
                ) AND NOT EXISTS (SELECT 1 FROM cloudkassir_receipts r WHERE r.refund_transaction_id=f.transaction_id)
                ORDER BY (f.transaction_id=$2) DESC NULLS LAST,f.transaction_id LIMIT 1
             )
             UPDATE cloudkassir_receipts SET confirmed_at=now(),refund_transaction_id=matched.transaction_id
             FROM matched WHERE id=$4",
        ).bind(order).bind(transaction).bind(amount).bind(id).execute(&mut **tx).await?;
    }
    sqlx::query(
        "UPDATE orders o SET fiscal_receipt_status=CASE
             WHEN p.refunded_kopecks > coalesce((SELECT sum(r.amount_kopecks) FROM cloudkassir_receipts r
                  WHERE r.order_id=$1 AND r.kind='IncomeReturn' AND r.confirmed_at IS NOT NULL),0)
                 THEN 'refund_submitted'
             WHEN o.status='refunded' THEN 'refund_confirmed'
             WHEN EXISTS(SELECT 1 FROM cloudkassir_receipts r
                    WHERE r.order_id=$1 AND r.kind='Income' AND r.confirmed_at IS NOT NULL) THEN 'confirmed'
             ELSE o.fiscal_receipt_status END
         FROM cloudpayments_orders p WHERE p.order_id=o.id AND o.id=$1 AND NOT p.is_test AND o.status IN ('paid','refunded')",
    ).bind(order).execute(&mut **tx).await?;
    Ok(())
}

#[cfg(test)]
mod commerce_integration {
    use super::*;
    #[tokio::test]
    #[ignore="requires disposable PostgreSQL 19 with all migrations"]
    async fn checkout_roundtrip() -> anyhow::Result<()> {
        let cfg=crate::config::AppConfig::from_env()?;
        let pool=sqlx::postgres::PgPoolOptions::new().max_connections(2).connect(&cfg.database_url).await?;
        let state=AppState::new(pool,cfg)?;
        let mut tx=state.db.begin().await?;
        let (module,seller):(Uuid,Uuid)=sqlx::query_as("SELECT id,seller_id FROM modules LIMIT 1").fetch_one(&mut *tx).await?;
        let buyer:Uuid=sqlx::query_scalar("SELECT id FROM users WHERE id<>$1 LIMIT 1").bind(seller).fetch_one(&mut *tx).await?;
        let id:Uuid=sqlx::query_scalar("INSERT INTO orders(buyer_id,provider,total_kopecks,status) VALUES($1,'cloudpayments',20000,'pending') RETURNING id").bind(buyer).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,builtin_license,activation_mode,pending_slots,sale_legal_model) VALUES($1,$2,$3,2,10000,20000,0,20000,true,'deferred',2,'direct_platform')")
            .bind(id).bind(module).bind(seller).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO cloudpayments_orders(order_id,email,is_test,expires_at) VALUES($1,'test@example.invalid',false,now()+interval '1 hour')").bind(id).execute(&mut *tx).await?;
        let mut n=Notification{invoice_id:Some(id),account_id:Some(buyer),amount:"199.99".into(),currency:Some("RUB".into()),test_mode:Some("0".into()),status:Some("Completed".into()),transaction_id:"77331199001".into(),payment_transaction_id:None,operation_type:Some("Payment".into()),date_time:None};
        let terminal=CallbackTerminal::Current;
        assert_eq!(handle_webhook(&state,&mut tx,"check",&n,terminal).await?,12);
        n.amount="200.00".into();
        assert_eq!(handle_webhook(&state,&mut tx,"pay",&n,terminal).await?,13);
        for event in ["check","check","pay","pay","fail"] {
            assert_eq!(handle_webhook(&state,&mut tx,event,&n,terminal).await?,0,"{event}");
        }
        let grants:Vec<(String,Vec<u8>)>=sqlx::query_as("SELECT license_key_hash,license_key_cipher FROM license_grants WHERE order_id=$1 AND status='pending_domain'").bind(id).fetch_all(&mut *tx).await?;
        assert_eq!(grants.len(),2);
        for (hash,sealed) in grants {
            let key=crate::services::licensing_hub::buyer_key(&sealed)?;
            assert_eq!(hash,crate::services::licensing_hub::sha256_hex(&key));
        }
        n.operation_type=Some("Refund".into());
        n.payment_transaction_id=Some(n.transaction_id.clone());
        n.transaction_id="77331199002".into();
        n.amount="50".into();
        for _ in 0..2 {assert_eq!(handle_webhook(&state,&mut tx,"refund",&n,terminal).await?,0);}
        n.amount="150".into();
        assert_eq!(handle_webhook(&state,&mut tx,"refund",&n,terminal).await?,13);
        n.transaction_id="77331199003".into();
        for _ in 0..2 {assert_eq!(handle_webhook(&state,&mut tx,"refund",&n,terminal).await?,0);}
        let result:(i64,i64,i64)=sqlx::query_as("SELECT
           (SELECT count(*) FROM license_grants WHERE order_id=$1 AND status='revoked'),
           (SELECT count(*) FROM cloudpayments_refunds WHERE order_id=$1),
           (SELECT sum(amount_kopecks)::bigint FROM ledger_entries WHERE order_id=$1 AND entry_type='refund_debit')")
           .bind(id).fetch_one(&mut *tx).await?;
        assert_eq!(result,(2,2,-20000));
        tx.rollback().await?;
        Ok(())
    }
}

pub(super) async fn cart_modules(state:&AppState,items:Vec<miropencart_templates::BasketItem>)
 -> Result<Vec<miropencart_templates::CartModule>,AppError>{
    let keys=items.iter().map(|item|item.slug.as_str()).collect::<Vec<_>>();
    let sql=format!("{PRODUCT_SQL} WHERE slug=ANY($1) AND status='published' AND NOT is_free AND NOT is_demo AND price_kopecks>0 ORDER BY array_position($1::text[],slug::text)");
    let rows=sqlx::query_as::<_,Product>(sqlx::AssertSqlSafe(sql)).bind(&keys).fetch_all(&state.db).await?;
    if rows.len()!=items.len(){return Err(AppError::NotFound)}
    Ok(items.into_iter().zip(rows).map(|(product,p)|{
        let test=p.supports_test_domains() && p.activation_sku.as_ref().is_none_or(|sku|
            state.config.activation_issuers.get(sku).is_some_and(|i|i.test_domains));
        miropencart_templates::CartModule{terms:miropencart_templates::PurchaseTerms{update_months:p.update_months,support_months:p.support_months},product,domains:p.requires_domains(),test,later:p.allow_deferred_domains,
            cover:cover_path(p.cover_url)}
    }).collect())
}

#[cfg(test)]
pub(super) async fn exercise_basket_payment(state:&AppState,id:Uuid)->anyhow::Result<()>{
    let mut tx=state.db.begin().await?;
    let buyer:Uuid=sqlx::query_scalar("SELECT buyer_id FROM orders WHERE id=$1").bind(id).fetch_one(&mut *tx).await?;
    let mut n=Notification{invoice_id:Some(id),account_id:Some(buyer),amount:"3000.00".into(),currency:Some("RUB".into()),test_mode:Some("0".into()),status:Some("Completed".into()),transaction_id:"77331199091".into(),payment_transaction_id:None,operation_type:Some("Payment".into()),date_time:None};
    for event in ["check","check","pay","pay"]{
        assert_eq!(handle_webhook(state,&mut tx,event,&n,CallbackTerminal::Current).await?,0,"{event}");
    }
    tx.commit().await?;
    let products: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT module_id FROM order_items WHERE order_id=$1"
    ).bind(id).fetch_all(&state.db).await?;
    assert_eq!(products.len(), 2);
    for &product in &products {
        assert!(!super::downloads::available(state,product,false,Some(buyer)).await?.is_empty());
        assert!(super::downloads::available(state,product,false,Some(Uuid::now_v7())).await?.is_empty());
    }
    let mut tx=state.db.begin().await?;
    let item:Uuid=sqlx::query_scalar("SELECT id FROM order_items WHERE order_id=$1 AND bound_domains=ARRAY['two.ru']").bind(id).fetch_one(&mut *tx).await?;
    n.operation_type=Some("Refund".into());
    n.payment_transaction_id=Some(n.transaction_id.clone());
    n.transaction_id="77331199092".into();
    n.amount="1000".into();
    assert_eq!(handle_webhook(state,&mut tx,"refund",&n,CallbackTerminal::Current).await?,13);
    sqlx::query("INSERT INTO cloudpayments_refund_requests(id,order_id,actor_id,amount_kopecks,prior_refunded_kopecks,status,transaction_id,operator_reason,selected_items) VALUES(uuidv7(),$1,$2,100000,0,'sent','77331199092','fixture',ARRAY[$3::uuid])")
        .bind(id).bind(super::admin_access::OWNER).bind(item).execute(&mut *tx).await?;
    for _ in 0..2 {
        assert_eq!(handle_webhook(state,&mut tx,"refund",&n,CallbackTerminal::Current).await?,0);
    }
    let jobs:Vec<(String,i64,i32)>=sqlx::query_as("SELECT kind,amount,jsonb_array_length(body->'Items') FROM mspos_jobs WHERE order_id=$1 ORDER BY kind").bind(id).fetch_all(&mut *tx).await?;
    assert_eq!(jobs,vec![("Income".into(),300000,3),("IncomeReturn".into(),100000,1)]);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM order_items WHERE order_id=$1 AND refunded_by IS NULL").bind(id).fetch_one(&mut *tx).await?,2);
    tx.commit().await?;
    for product in products {
        let entitled = super::downloads::entitled(state,product,Some(buyer)).await?;
        assert!(entitled.is_some() && entitled != Some(item));
        assert!(!super::downloads::available(state,product,false,Some(buyer)).await?.is_empty());
    }
    Ok(())
}
