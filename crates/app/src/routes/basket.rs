use super::visitor;
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Extension,
    extract::{RawQuery, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use miropencart_templates::{Basket, BasketItem, Kopecks};

fn keys(headers: &HeaderMap) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(raw) = headers
        .get_all("cookie")
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(';'))
        .find_map(|s| s.trim().strip_prefix("miro_cart="))
    {
        for slug in raw.split(',').take(12) {
            if (1..=128).contains(&slug.len())
                && slug
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                && !keys.iter().any(|k| k == slug)
            {
                keys.push(slug.to_owned());
            }
        }
    }
    keys
}

pub(super) async fn load(
    state: &AppState,
    headers: &HeaderMap,
    lang: String,
) -> Result<Basket, AppError> {
    let keys = keys(headers);
    let mut items = Vec::new();
    let mut sum = 0i64;
    if !keys.is_empty() {
        let rows: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT slug,title,module_public_unit_price(id,price_kopecks)
           FROM modules WHERE slug=ANY($1) AND status='published' AND NOT is_free
           AND NOT is_demo AND price_kopecks>0 ORDER BY array_position($1::text[],slug::text)",
        )
        .bind(&keys)
        .fetch_all(&state.db)
        .await?;
        for (slug, title, price) in rows {
            sum = sum.saturating_add(price);
            items.push(BasketItem {
                slug,
                title,
                price: Kopecks(price),
            });
        }
    }
    Ok(Basket {
        lang,
        items,
        total: Kopecks(sum),
    })
}

pub async fn show(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    RawQuery(query): RawQuery,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let basket = load(&state, &h, lang.clone()).await?;
    let preview = query.as_deref() == Some("preview");
    let email = if preview
        && super::auth::admin_session(&state, &h)
            .await?
            .is_some_and(|a| a.user_id == super::admin_access::OWNER)
    {
        Some("buyer@example.org".to_owned())
    } else if query.is_none() && enabled() {
        super::customer::current(&state, &h)
            .await?
            .filter(|b| b.email_verified)
            .and_then(|b| b.email)
    } else {
        None
    };
    if !basket.items.is_empty()
        && let Some(email) = email
    {
        let lines = super::cloud_checkout::cart_modules(&state, basket.items).await?;
        return Ok(
            visitor::no_store(HtmlTemplate(miropencart_templates::CartCheckout {
                lang,
                preview,
                email,
                lines,
                total: basket.total,
                request: uuid::Uuid::now_v7().to_string(),
            }))
            .into_response(),
        );
    }
    if query.is_none()
        && let Some(first) = basket.items.first()
        && super::customer::current(&state, &h).await?.is_some()
    {
        let response = super::cloud_checkout::checkout(
            state.clone(),
            lang.clone(),
            first.slug.clone(),
            h.clone(),
            Some(basket),
        )
        .await?;
        if response.status().is_success() {
            return Ok(response);
        }
        // Keep removal and the remaining products accessible if checkout is paused.
        return Ok(visitor::no_store(HtmlTemplate(load(&state, &h, lang).await?)).into_response());
    }
    Ok(visitor::no_store(HtmlTemplate(basket)).into_response())
}

#[test]
fn bounded_unique_slugs() {
    let mut h = HeaderMap::new();
    h.insert(
        "cookie",
        "other=x; miro_cart=foo,foo,../login,bar_2,https://example.org"
            .parse()
            .unwrap(),
    );
    assert_eq!(keys(&h), ["foo", "bar_2"]);
    h.insert(
        "cookie",
        format!(
            "miro_cart={}",
            (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
        )
        .parse()
        .unwrap(),
    );
    assert_eq!(keys(&h).len(), 12);
}

/// A provider amount cannot identify two equally priced licenses.
/// Only consume the selection stored before sending the refund to the gateway.
pub(super) async fn reverse(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    order: uuid::Uuid,
    reference: &str,
    amount: i64,
) -> Result<(), AppError> {
    use crate::services::seller_integrations::{PurchaseEvent, record_selected};
    use uuid::Uuid;
    let invalid = || AppError::BadRequest("Нужна сверка состава возврата.".into());
    let ids:Vec<Uuid>=sqlx::query_scalar("SELECT selected_items FROM cloudpayments_refund_requests WHERE order_id=$1 AND transaction_id=$2 AND status='confirmed' AND amount_kopecks=$3")
 .bind(order).bind(reference).bind(amount).fetch_optional(&mut **tx).await?.ok_or_else(invalid)?;
    let lines:Vec<(Uuid,Uuid,String,i64,i64,i64)>=sqlx::query_as("SELECT id,seller_id,sale_legal_model,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks FROM order_items WHERE order_id=$1 AND id=ANY($2) AND refunded_by IS NULL AND qty=1 AND receipt_position IS NOT NULL FOR UPDATE")
 .bind(order).bind(&ids).fetch_all(&mut **tx).await?;
    if ids.is_empty()
        || lines.len() != ids.len()
        || lines.iter().try_fold(0i64, |sum, x| sum.checked_add(x.3)) != Some(amount)
    {
        return Err(invalid());
    }
    for (id, seller, model, gross, fee, net) in lines {
        let author = match model.as_str() {
            "direct_platform" => 0,
            "agent" if net >= 0 && fee >= 0 && net.checked_add(fee) == Some(gross) => net,
            _ => return Err(invalid()),
        };
        sqlx::query("UPDATE order_items SET refunded_by=$2 WHERE id=$1")
            .bind(id)
            .bind(reference)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE modules SET sales_count=greatest(0,sales_count-1) WHERE id=(SELECT module_id FROM order_items WHERE id=$1)").bind(id).execute(&mut **tx).await?;
        sqlx::query("UPDATE license_grants SET status='revoked',rev_epoch=rev_epoch+1,updated_at=now() WHERE order_item_id=$1 AND status<>'revoked'").bind(id).execute(&mut **tx).await?;
        sqlx::query("INSERT INTO marketplace_activation_events(item_id,domain,kind) SELECT item_id,domain,'revoke' FROM marketplace_activation_events WHERE item_id=$1 AND kind='grant' ON CONFLICT DO NOTHING").bind(id).execute(&mut **tx).await?;
        for (suffix, user, n) in [
            ("seller", Some(seller), author),
            ("platform", None, gross - author),
        ] {
            if n > 0 {
                sqlx::query("INSERT INTO ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key) VALUES($1,$2,'refund_debit',$3,$4)")
 .bind(user).bind(order).bind(-n).bind(format!("cloud-refund:{reference}:{id}:{suffix}")).execute(&mut **tx).await?;
            }
        }
        record_selected(
            tx,
            order,
            PurchaseEvent::Refunded {
                reference,
                amount: gross,
                seller_debit: author,
                full: true,
            },
            Some(id),
        )
        .await?;
    }
    Ok(())
}

pub(super) fn selected_receipt(
    mut raw: serde_json::Value,
    indices: &[i32],
    sum: i64,
) -> Result<serde_json::Value, AppError> {
    let invalid = || AppError::BadRequest("Позиции возврата не совпадают с чеком.".into());
    if indices.is_empty() || !indices.windows(2).all(|a| a[0] < a[1]) {
        return Err(invalid());
    }
    let body = &mut raw["cloudpayments"]["customerReceipt"];
    let all = body["Items"].as_array().ok_or_else(invalid)?;
    let subset = indices
        .iter()
        .map(|pos| all.get(*pos as usize).cloned().ok_or_else(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    if subset.iter().try_fold(0i64, |v, item| {
        v.checked_add(super::cloud_refunds::money(&item["amount"])?)
    }) != Some(sum)
    {
        return Err(invalid());
    }
    body["Items"] = serde_json::Value::Array(subset);
    body["amounts"]["electronic"] = serde_json::Value::Number(super::cloud_checkout::decimal(sum));
    super::cloud_refunds::refund_snapshot(&raw, sum, sum)
}

fn enabled() -> bool {
    std::env::var("MIRO_UNIFIED_CART").as_deref() == Ok("1")
}

#[derive(serde::Deserialize)]
pub struct CartForm {
    request: uuid::Uuid,
    licenses: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct License {
    slug: String,
    main: String,
    test: String,
    later: bool,
    price: i64,
}

pub async fn place(
    State(s): State<AppState>,
    h: HeaderMap,
    axum::Form(f): axum::Form<CartForm>,
) -> Result<Response, AppError> {
    super::auth::require_same_origin(&s, &h)?;
    if !enabled() {
        return Err(AppError::NotFound);
    }
    let invalid = || AppError::BadRequest("Проверьте корзину и домены лицензий.".into());
    let licenses: Vec<License> = serde_json::from_str(&f.licenses).map_err(|_| invalid())?;
    let slugs = keys(&h);
    if !(1..=12).contains(&licenses.len())
        || slugs
            .iter()
            .any(|key| !licenses.iter().any(|l| &l.slug == key))
    {
        return Err(invalid());
    }
    let mut forms = Vec::new();
    for l in licenses {
        if !slugs.contains(&l.slug)
            || l.price <= 0
            || [&l.main, &l.test]
                .iter()
                .any(|d| d.len() > 253 || d.chars().any(char::is_control))
            || l.later && (!l.main.is_empty() || !l.test.is_empty())
        {
            return Err(invalid());
        }
        forms.push((
            l.slug,
            super::payments::CheckoutForm {
                displayed_kopecks: Some(l.price),
                request_id: f.request,
                quantity: 1,
                domains: l.main,
                test_domains: l.test,
                deferred_activation: l.later.then(|| "on".into()),
                promo: String::new(),
                payment_method: "card".into(),
                company_name: String::new(),
                company_address: String::new(),
                company_inn: String::new(),
                company_kpp: String::new(),
            },
        ));
    }
    super::cloud_checkout::place(s, h, forms, true).await
}

#[test]
fn same_price_independent_suppliers() {
    use serde_json::json;
    let input = json!({"cloudpayments":{"customerReceipt":{"Items":[
        {"price":10,"amount":10,"quantity":1,"supplierInfo":{"inn":"a"}},
        {"price":10,"amount":10,"quantity":1,"supplierInfo":{"inn":"b"}}
    ],"amounts":{"electronic":20}}}});
    for (positions, amount) in [
        (vec![0, 0], 2000),
        (vec![2], 1000),
        (vec![1], 2000),
        (vec![], 0),
    ] {
        assert!(selected_receipt(input.clone(), &positions, amount).is_err());
    }
    let one = selected_receipt(input, &[1], 1000).unwrap();
    let items = one["cloudpayments"]["customerReceipt"]["Items"]
        .as_array()
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["supplierInfo"]["inn"], "b");
}

#[tokio::test]
#[ignore = "disposable PostgreSQL 19 only"]
async fn one_refunded_license_keeps_sibling() -> anyhow::Result<()> {
    use uuid::Uuid;
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    let (module, seller): (Uuid, Uuid) = sqlx::query_as("SELECT id,seller_id FROM modules LIMIT 1")
        .fetch_one(&mut *tx)
        .await?;
    let buyer: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE id<>$1 LIMIT 1")
        .bind(seller)
        .fetch_one(&mut *tx)
        .await?;
    let order:Uuid=sqlx::query_scalar("INSERT INTO orders(buyer_id,provider,total_kopecks,status,paid_at,external_payment_id) VALUES($1,'cloudpayments',20000,'paid',now(),'98330001') RETURNING id").bind(buyer).fetch_one(&mut *tx).await?;
    let items:Vec<Uuid>=sqlx::query_scalar("INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,builtin_license,activation_mode,pending_slots,sale_legal_model,receipt_position) SELECT $1,$2,$3,1,10000,10000,0,10000,true,'deferred',1,'direct_platform',n FROM generate_series(0,1)n RETURNING id").bind(order).bind(module).bind(seller).fetch_all(&mut *tx).await?;
    sqlx::query("INSERT INTO cloudpayments_orders(order_id,email,is_test,expires_at,fiscal_source) VALUES($1,'test@example.invalid',false,now()+interval '1 hour','mspos')").bind(order).execute(&mut *tx).await?;
    crate::services::licensing_hub::issue_paid_grants(&mut tx, order).await?;
    sqlx::query("INSERT INTO cloudpayments_refunds(transaction_id,order_id,amount_kopecks) VALUES('98330002',$1,10000)").bind(order).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO cloudpayments_refund_requests(id,order_id,actor_id,amount_kopecks,prior_refunded_kopecks,status,transaction_id,operator_reason,selected_items) VALUES(uuidv7(),$1,$2,10000,0,'confirmed','98330002','fixture',ARRAY[$3::uuid])").bind(order).bind(buyer).bind(items[1]).execute(&mut *tx).await?;
    reverse(&mut tx, order, "98330002", 10000).await?;
    assert!(reverse(&mut tx, order, "98330002", 10000).await.is_err());
    let active: Vec<Uuid> = sqlx::query_scalar(
        "SELECT order_item_id FROM license_grants WHERE order_id=$1 AND status<>'revoked'",
    )
    .bind(order)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(active, vec![items[0]]);
    let income: Vec<i64> =
        sqlx::query_scalar("SELECT income FROM cp_expected WHERE sale=$1 ORDER BY gross")
            .bind(order)
            .fetch_all(&mut *tx)
            .await?;
    assert_eq!(income, vec![-10000, 20000]);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "disposable PostgreSQL 19 only"]
async fn one_refunded_license_mixed_sellers() -> anyhow::Result<()> {
    use uuid::Uuid;
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    let people: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM users ORDER BY id LIMIT 4")
        .fetch_all(&mut *tx)
        .await?;
    let modules: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM modules WHERE NOT is_demo ORDER BY id LIMIT 3")
            .fetch_all(&mut *tx)
            .await?;
    let state = AppState::new(pool.clone(), crate::config::AppConfig::from_env()?)?;
    let payload = serde_json::json!({"cloudpayments":{"customerReceipt":{"Items":[
        {"price":100,"amount":100,"quantity":1,"label":"direct"},
        {"price":100,"amount":100,"quantity":1,"label":"first","AgentSign":64,"PurveyorData":{"Inn":"7707083893"}},
        {"price":100,"amount":100,"quantity":1,"label":"second","AgentSign":64,"PurveyorData":{"Inn":"7702070139"}}
    ],"amounts":{"electronic":300}}}});
    let order:Uuid=sqlx::query_scalar("INSERT INTO orders(buyer_id,provider,total_kopecks,status,fiscal_receipt_payload) VALUES($1,'cloudpayments',30000,'pending',$2) RETURNING id").bind(people[3]).bind(payload).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO legal_documents(doc_type,version,title,body_md,body_sha256) VALUES('seller_agency_offer','basket-test','test','test',repeat('0',64))").execute(&mut *tx).await?;
    let mut items = vec![];
    for (pos, fee) in [0_i64, 1500, 1250].into_iter().enumerate() {
        let agreement = if pos == 0 {
            None
        } else {
            Some(sqlx::query_scalar::<_,Uuid>("INSERT INTO seller_agreements(agreement_number,user_id,kind,legal_doc_id,doc_version,doc_sha256,legal_type,profile_snapshot,sign_method)
        SELECT $1,$2,'joining_statement',id,'1',repeat('0',64),'ip','{}','passkey' FROM legal_documents LIMIT 1 RETURNING id")
        .bind(Uuid::now_v7().to_string()).bind(people[pos]).fetch_one(&mut *tx).await?)
        };
        let item:Uuid=sqlx::query_scalar("INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,sale_legal_model,receipt_position,seller_agreement_id,applied_fee_bps) VALUES($1,$2,$3,1,10000,10000,$4,$5,$6,$7,$8,$9) RETURNING id")
        .bind(order).bind(modules[pos]).bind(people[pos]).bind(fee).bind(10000-fee).bind(if pos==0{"direct_platform"}else{"agent"}).bind(pos as i32).bind(agreement).bind(fee as i16).fetch_one(&mut *tx).await?;
        items.push(item);
    }
    sqlx::query("INSERT INTO cloudpayments_orders(order_id,email,is_test,expires_at,fiscal_source) VALUES($1,'test@example.invalid',false,now()+interval '1 hour','mspos')").bind(order).execute(&mut *tx).await?;
    for _ in 0..2 {
        super::cloud_checkout::complete_payment(
            &state,
            &mut tx,
            order,
            "98330011",
            false,
            "submitted",
        )
        .await?;
        super::mspos::queue(&mut tx, order, None).await?;
    }
    sqlx::query("INSERT INTO cloudpayments_refund_requests(id,order_id,actor_id,amount_kopecks,prior_refunded_kopecks,status,transaction_id,operator_reason,selected_items) VALUES(uuidv7(),$1,$2,10000,0,'sent','98330012','fixture',ARRAY[$3::uuid])").bind(order).bind(people[0]).bind(items[1]).execute(&mut *tx).await?;
    for _ in 0..2 {
        assert!(
            super::cloud_checkout::settle_verified(
                &state,
                &mut tx,
                order,
                "98330012",
                10000,
                "2026-12-17T10:12:34Z"
            )
            .await?
        );
    }
    let fiscal:Vec<(String,i64,i32,String)>=sqlx::query_as("SELECT kind,amount,jsonb_array_length(body->'Items'),body->'Items'->0->>'label' FROM mspos_jobs WHERE order_id=$1 ORDER BY kind").bind(order).fetch_all(&mut *tx).await?;
    assert_eq!(
        fiscal,
        vec![
            ("Income".into(), 30000, 3, "direct".into()),
            ("IncomeReturn".into(), 10000, 1, "first".into())
        ]
    );
    let income: Vec<i64> =
        sqlx::query_scalar("SELECT income FROM cp_expected WHERE sale=$1 ORDER BY gross")
            .bind(order)
            .fetch_all(&mut *tx)
            .await?;
    assert_eq!(income, vec![-1500, 12750]);
    let balances:Vec<(i64,String)>=sqlx::query_as("SELECT remaining,check_state FROM payout_sale_balances WHERE order_id=$1 ORDER BY remaining").bind(order).fetch_all(&mut *tx).await?;
    assert_eq!(
        balances,
        vec![(0, "matched".into()), (8750, "matched".into())]
    );
    let reports: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT gross_refund,fee_after_refund FROM payout_reportable_sales WHERE order_id=$1 ORDER BY gross_refund",
    )
    .bind(order)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(reports, vec![(0, 1250), (10000, 0)]);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL with synthetic local archives and simulated MSPOS"]
async fn one_cart_placement() -> anyhow::Result<()> {
    let mut cfg = crate::config::AppConfig::from_env()?;
    anyhow::ensure!(
        cfg.database_url
            .starts_with("postgres://postgres:fixture@127.0.0.1:")
    );
    cfg.primary_origin = "https://miropencart.ru/".parse()?;
    cfg.cloudpayments_mode = "live".into();
    cfg.cloudpayments_live_scope = "smoke".into();
    cfg.cloudpayments_fiscal_mode = "cloud_checks".into();
    cfg.cloudpayments_smoke_module = "store-contact-schema".into();
    cfg.cloudpayments_public_id = "local_stub".into();
    cfg.cloudpayments_api_secret = "local_fixture".into();
    let db = sqlx::PgPool::connect(&cfg.database_url).await?;
    let state = AppState::new(db.clone(), cfg)?;
    let mut h = HeaderMap::new();
    h.insert(
        "cookie",
        format!(
            "__Host-miropencart-customer={}",
            std::env::var("MOCK_CUSTOMER")?
        )
        .parse()?,
    );
    let id = uuid::Uuid::now_v7();
    for _ in 0..2 {
        let lines = [
            ("strizh", "one.ru"),
            ("strizh", "two.ru"),
            ("indexnow", "one.ru"),
        ]
        .into_iter()
        .map(|(slug, dom)| {
            (
                slug.to_string(),
                super::payments::CheckoutForm {
                    request_id: id,
                    quantity: 1,
                    domains: dom.into(),
                    test_domains: String::new(),
                    deferred_activation: None,
                    displayed_kopecks: Some(100000),
                    payment_method: "card".into(),
                    promo: String::new(),
                    company_address: String::new(),
                    company_name: String::new(),
                    company_inn: String::new(),
                    company_kpp: String::new(),
                },
            )
        })
        .collect();
        let reply = super::cloud_checkout::place(state.clone(), h.clone(), lines, true).await?;
        assert_eq!(reply.status(), 303);
        assert_eq!(reply.headers()["location"], format!("/account/orders/{id}"));
    }
    let row:(i64,i32,i64,i64)=sqlx::query_as("SELECT total_kopecks,jsonb_array_length(fiscal_receipt_payload->'cloudpayments'->'customerReceipt'->'Items'),(SELECT count(*) FROM order_items WHERE order_id=$1),(SELECT count(*) FROM cloudpayments_orders WHERE order_id=$1) FROM orders WHERE id=$1").bind(id).fetch_one(&db).await?;
    assert_eq!(row, (300000, 3, 3, 1));
    super::cloud_checkout::exercise_basket_payment(&state,id).await?;
    Ok(())
}
