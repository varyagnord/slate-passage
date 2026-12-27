use axum::{
    Form,
    extract::{Extension, Query, State},
    http::HeaderMap,
    response::{Redirect, Response},
};
use miropencart_templates::{AdminCloudRefundTemplate, Kopecks};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    cloud_checkout::{decimal, transaction_id},
    seller_products::amount,
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

fn financial(value: i64) -> String {
    if value == 0 { return "0 ₽".into(); }
    if value < 0 { return format!("−{},{:02} ₽", value.unsigned_abs()/100, value.unsigned_abs()%100) }
    Kopecks(value).to_string()
}

const ORDER: &str = "
    SELECT o.id,o.buyer_id,m.title,o.status,o.total_kopecks,p.refunded_kopecks,
           p.is_test,p.smoke,p.terminal_public_id,o.external_payment_id AS transaction,
           ((NOT p.smoke OR m.slug='store-contact-schema') AND (i.sale_legal_model='direct_platform' OR (NOT p.smoke AND i.sale_legal_model='agent')) AND i.qty=1
             AND EXISTS (SELECT FROM mspos_jobs j JOIN cloudkassir_receipts r ON r.order_id=j.order_id
               AND r.source='mspos' AND r.kind='Income' AND r.amount_kopecks=j.amount AND r.confirmed_at IS NOT NULL
               WHERE j.order_id=o.id AND j.operation='sale' AND j.kind='Income' AND j.amount=o.total_kopecks
                 AND j.terminal=p.terminal_public_id AND j.ofd_at IS NOT NULL)) AS mspos_confirmed,
           o.fiscal_receipt_payload AS fiscal,p.fiscal_source='mspos' AS local_kkt,p.fiscal_source='npd_kkt' AS npd_kkt
    FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
    JOIN order_items i ON i.order_id=o.id JOIN modules m ON m.id=i.module_id
    WHERE o.id=$1 AND o.provider='cloudpayments' ORDER BY i.id LIMIT 1";

#[derive(sqlx::FromRow)]
struct Order {
    id: Uuid,
    buyer_id: Uuid,
    title: String,
    status: String,
    total_kopecks: i64,
    refunded_kopecks: i64,
    is_test: bool,
    smoke: bool,
    mspos_confirmed: bool,
    terminal_public_id: Option<String>,
    transaction: Option<String>,
    fiscal: Value,
    npd_kkt: bool,
    local_kkt:bool,
}

impl Order {
    async fn reconciliation(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> Result<(String, bool), AppError> {
        if self.is_test {
            return Ok(("Тестовая оплата не меняет баланс".into(), true));
        }
        let (seller, platform, items): (i64, i64, i64) = sqlx::query_as(
            "SELECT -coalesce(sum(amount_kopecks) FILTER(WHERE user_id IS NOT NULL),0)::bigint,
                  -coalesce(sum(amount_kopecks) FILTER(WHERE user_id IS NULL),0)::bigint,
                  (SELECT count(*) FROM order_items WHERE order_id=$1)
           FROM ledger_entries WHERE order_id=$1 AND entry_type='refund_debit'",
        )
        .bind(self.id)
        .fetch_one(db)
        .await?;
        Ok((
            format!(
                "Списано у автора {} · у площадки {}",
                financial(seller),
                financial(platform)
            ),
            (items == 1 || self.local_kkt && items>1 && items<=12)
                && seller >= 0
                && platform >= 0
                && seller.checked_add(platform) == Some(self.refunded_kopecks),
        ))
    }

    fn remaining(&self) -> i64 {
        self.total_kopecks - self.refunded_kopecks
    }

    fn pilot_block(&self, actor: Uuid) -> Option<&'static str> {
        if self.smoke && !(self.local_kkt && !self.is_test && matches!(self.total_kopecks, 1000 | 2000)
            && actor == super::admin_access::OWNER) {
            return Some("Для этой закрытой покупки возврат недоступен.");
        }
        if self.local_kkt && !self.mspos_confirmed {
            return Some("Ожидается подтверждение чека прихода MSPOS в ОФД.");
        }
        None
    }

    fn reason(&self, state: &AppState, actor: Uuid) -> Option<&'static str> {
        if let Some(reason) = self.pilot_block(actor) {
            return Some(reason);
        }
        if self.status != "paid" || self.remaining() <= 0 {
            return Some("У заказа нет оплаченной суммы для возврата.");
        }
        if super::cloud_checkout::payment_credentials(
            state,
            self.npd_kkt,
            self.is_test,
            self.terminal_public_id.as_deref(),
        )
        .is_none()
        {
            return Some("Для возврата нужен исходный терминал в режиме этой оплаты.");
        }
        if self
            .transaction
            .as_deref()
            .is_none_or(|value| !transaction_id(value))
        {
            return Some("У оплаты отсутствует подтверждённая транзакция CloudPayments.");
        }
        None
    }
}

#[derive(Deserialize)]
pub struct RefundQuery {
    order: Option<Uuid>,
}

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Query(query): Query<RefundQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let order = if let Some(id) = query.order {
        Some(
            sqlx::query_as::<_, Order>(ORDER)
                .bind(id)
                .fetch_optional(&state.db)
                .await?
                .ok_or(AppError::NotFound)?,
        )
    } else {
        None
    };
    let mut template = AdminCloudRefundTemplate {
        choices: Vec::new(), tracking: false, gateway: String::new(), ofd: String::new(),
        lang,
        order_id: String::new(),
        title: String::new(),
        paid: Kopecks(0),
        refunded: Kopecks(0),
        remaining: Kopecks(0),
        is_test: false,
        reason: None,
        operations: Vec::new(),
        recent: if order.is_some() {
            vec![]
        } else {
            sqlx::query_as::<_,(String,String,i64,i64,bool)>("SELECT o.id::text,to_char(o.paid_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),o.total_kopecks,p.refunded_kopecks,p.is_test
             FROM orders o JOIN cloudpayments_orders p ON p.order_id=o.id
             WHERE o.provider='cloudpayments' AND o.paid_at IS NOT NULL AND (NOT p.smoke OR ($1 AND p.fiscal_source='mspos'))
             ORDER BY o.paid_at DESC,o.id LIMIT 20").bind(admin.user_id == super::admin_access::OWNER).fetch_all(&state.db).await?
             .into_iter().map(|(id,when,paid,returned,test)|(id,when,Kopecks(paid),Kopecks(returned),test)).collect()
        },
        receipt: String::new(),
        accounting: String::new(),
        request_id: Uuid::now_v7().to_string(),
    };
    if let Some(order) = order {
        template.reason = order.reason(&state, admin.user_id);
        template.order_id = order.id.to_string();
        template.paid = Kopecks(order.total_kopecks);
        template.refunded = Kopecks(order.refunded_kopecks);
        template.remaining = Kopecks(order.remaining());
        let (accounting, balanced) = order
            .reconciliation(&mut *state.db.acquire().await?)
            .await?;
        template.accounting = accounting;
        if !balanced {
            template.reason =
                Some("Остановлено до сверки позиций заказа и проводок с возвратами банка.");
        }
        template.title = order.title.clone();
        if order.local_kkt && order.fiscal["cloudpayments"]["customerReceipt"]["Items"].as_array().is_some_and(|x|x.len()>1){
            template.title="Заказ из нескольких лицензий".into();
            let rows: Vec<(Uuid,String,i64)>=sqlx::query_as("SELECT i.id, concat(i.receipt_position+1,' · ',m.title,' ',i.bound_domains[1],' · тестовый ' || (i.license_domains->0->>'test')),i.line_total_kopecks FROM order_items i JOIN modules m ON m.id=i.module_id WHERE i.order_id=$1 AND i.refunded_by IS NULL ORDER BY i.receipt_position").bind(order.id).fetch_all(&state.db).await?;
            template.choices=rows.into_iter().map(|(id,name,sum)|(id.to_string(),name,Kopecks(sum))).collect();
        }
        template.is_test = order.is_test;
        template.receipt = if order.npd_kkt {
            "Чек НПД и корректировку дохода проверьте отдельно".into()
        } else {
            let confirmed:i64=sqlx::query_scalar("SELECT coalesce(sum(amount_kopecks),0)::bigint FROM cloudkassir_receipts WHERE order_id=$1 AND kind='IncomeReturn' AND confirmed_at IS NOT NULL").bind(order.id).fetch_one(&state.db).await?;
            match order.refunded_kopecks.cmp(&confirmed) {
                std::cmp::Ordering::Equal if confirmed == 0 => {
                    "Подтверждённых возвратов пока нет".into()
                }
                std::cmp::Ordering::Equal => {
                    "Сумма чеков возврата совпадает с возвратами банка".into()
                }
                _ => format!(
                    "Нужна сверка. Чеки возврата подтверждены на {}",
                    financial(confirmed)
                ),
            }
        };
        let operations: Vec<(i64,String,String,String,String,Option<String>)> = sqlx::query_as(
            "SELECT r.amount_kopecks,r.status,to_char(r.created_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI'),
              coalesce(u.display_name,'—'),coalesce(r.operator_reason,'—'),r.transaction_id
              FROM cloudpayments_refund_requests r LEFT JOIN users u ON u.id=r.actor_id WHERE r.order_id=$1
             ORDER BY r.created_at DESC LIMIT 20",
        ).bind(order.id).fetch_all(&state.db).await?;
        if let Some((value,status,_,_,_,reference)) = operations.iter()
            .find(|(_,status,..)| matches!(status.as_str(),"sending"|"sent"|"review"))
        {
            template.reason.get_or_insert("Возврат уже запрошен. Повторная отправка заблокирована.");
            template.tracking = status != "review";
            if order.refunded_kopecks == 0 && !order.npd_kkt {
                template.receipt = "Чек возврата ожидает подтверждения операции. Повторно оформлять возврат не нужно.".into();
            }
            if let Some(id) = reference.as_deref().filter(|v| transaction_id(v)) {
                let info = tokio::time::timeout(std::time::Duration::from_secs(3),
                    refund_progress(&state,&order,id,*value)).await.ok().flatten()
                    .unwrap_or("Статус банка пока не удалось сверить. Дождитесь уведомления.");
                template.gateway = format!("CloudPayments · № {id} · {info}");
            }
        }
        if order.local_kkt && order.refunded_kopecks > 0 {
            let (total,received,printed,unsent,docs,jobs):(i64,i64,i64,i64,String,i64) = sqlx::query_as(
                "SELECT coalesce(sum(j.amount),0)::bigint, count(j.ofd_at),count(j.proof),
                  count(*) FILTER(WHERE j.delivery='site' AND j.emailed IS NULL),
                  coalesce(string_agg('№ '||r.document_number,', ' ORDER BY j.created_at),''),count(*)
                 FROM mspos_jobs j LEFT JOIN cloudkassir_receipts r ON r.order_id=j.order_id
                   AND r.kind=j.kind AND r.source='mspos' AND r.refund_transaction_id=substr(j.operation,7)
                 WHERE j.order_id=$1 AND j.kind='IncomeReturn'")
                .bind(order.id).fetch_one(&state.db).await?;

            template.ofd = if total != order.refunded_kopecks {
                "Сумма заданий кассы расходится с возвратами. Требуется сверка.".into()
            } else if printed < jobs || printed == 0 {
                template.tracking=true;
                "MSPOS-K · Ожидаем формирования чека возврата.".into()
            } else if received < printed {
                template.tracking=true;
                "Чек сформирован. Ждём подтверждения ОФД.".into()
            } else if unsent > 0 {
                template.tracking=true;
                format!("ОФД подтвердил чек возврата {docs}. Письмо ожидает отправки.")
            } else { format!("ОФД подтвердил возврат · ФД {docs}") };
        }
        if template.tracking { template.reason.get_or_insert("Дождитесь завершения предыдущей операции."); }
        if template.reason.is_none() && !admin.fresh {
            template.reason = Some("Для отправки возврата необходим свежий вход с Passkey.");
        }
        template.operations = operations
            .into_iter()
            .map(|(amount, status, when, actor, note, reference)| {
                (
                    Kopecks(amount),
                    match status.as_str() {
                        "confirmed" => "Подтверждён",
                        "rejected" => "Отклонён",
                        "sent" => "Запрос принят, ждём уведомления CloudPayments",
                        "sending" => "Запрос отправляется",
                        _ => "Требуется сверка в CloudPayments",
                    },
                    when,
                    actor,
                    reference.filter(|id|transaction_id(id)).map_or_else(||note.clone(),|id|format!("{note} · № {id}")),
                )
            })
            .collect();
    }
    if !template.order_id.is_empty() && crate::delivery::hx_target_is(&headers, "section", "refund-status") {
        return Ok(visitor::no_store(HtmlTemplate(template.as_refund_panel())));
    }
    Ok(visitor::no_store(HtmlTemplate(template)))
}

#[derive(Deserialize)]
pub struct RefundForm {
    #[serde(default)] selection:String,
    order_id: Uuid,
    request_id: Uuid,
    amount: String,
    confirmed: Option<String>,
    expected_refunded: i64,
    reason: String,
}

pub async fn submit(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<RefundForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let refund = amount(&form.amount)
        .filter(|value| *value > 0)
        .ok_or_else(|| AppError::BadRequest("Укажите сумму возврата.".into()))?;
    if form.confirmed.as_deref() != Some("yes") {
        return Err(AppError::BadRequest("Подтвердите сумму и возврат.".into()));
    }
    let mut tx = state.db.begin().await?;
    let order = sqlx::query_as::<_, Order>(AssertSqlSafe(format!("{ORDER} FOR UPDATE OF o,p")))
        .bind(form.order_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    let redirect = Redirect::to(&format!("/admin/payments/refunds?order={}", order.id));
    if sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM cloudpayments_refund_requests WHERE id=$1 AND order_id=$2)",
    )
    .bind(form.request_id)
    .bind(order.id)
    .fetch_one(&mut *tx)
    .await?
    {
        return Ok(redirect);
    }
    if let Some(reason) = order.reason(&state, admin.user_id) {
        return Err(AppError::BadRequest(reason.into()));
    }
    if order.refunded_kopecks != form.expected_refunded {
        return Err(AppError::BadRequest(
            "Остаток изменился. Откройте заказ заново и проверьте сумму.".into(),
        ));
    }
    if !order.reconciliation(&mut tx).await?.1 {
        return Err(AppError::BadRequest(
            "Перед новым возвратом требуется сверка позиций и проводок.".into(),
        ));
    }
    let note = form.reason.trim();
    if !(4..=300).contains(&note.chars().count()) || note.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "Укажите основание возврата от 4 до 300 символов.".into(),
        ));
    }
    if refund > order.remaining() {
        return Err(AppError::BadRequest(
            "Сумма превышает остаток оплаты.".into(),
        ));
    }
    let transaction = order
        .transaction
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| AppError::BadRequest("Номер транзакции оплаты недоступен.".into()))?;
    if order.local_kkt && (!super::mspos::allowed(&state) ||
        !sqlx::query_scalar::<_,bool>("SELECT coalesce(alive_until>clock_timestamp() AND terminal=$1,false)
         AND NOT EXISTS(SELECT FROM mspos_jobs WHERE ofd_at IS NULL) FROM mspos_control FOR SHARE")
        .bind(&state.config.cloudpayments_public_id).fetch_one(&mut *tx).await?) {
        return Err(AppError::BadRequest("Для возврата проверьте подключение исходной кассы.".into()));
    }
    let mut selected=Vec::new();
    if order.local_kkt && order.fiscal["cloudpayments"]["customerReceipt"]["Items"].as_array().is_some_and(|x|x.len()>1){
        if admin.user_id!=super::admin_access::OWNER{return Err(AppError::Forbidden)}
        super::payouts::strong(&mut tx,admin).await?;
        let rows:Vec<(Uuid,i64)>=sqlx::query_as("SELECT id,line_total_kopecks FROM order_items WHERE order_id=$1 AND refunded_by IS NULL AND receipt_position IS NOT NULL ORDER BY receipt_position FOR UPDATE")
            .bind(order.id).fetch_all(&mut *tx).await?;
        let mut sum=0;
        for (id,n) in rows {
            if form.selection=="all" || form.selection==id.to_string(){selected.push(id);sum+=n;}
        }
        if selected.is_empty() || sum!=refund{return Err(AppError::BadRequest("Сумма должна совпадать со стоимостью выбранных лицензий.".into()))}
    }
    let payload = refund_payload(transaction, refund, order.total_kopecks, &order.fiscal,
        order.local_kkt, order.npd_kkt)?;
    let reserved = sqlx::query(
        "INSERT INTO cloudpayments_refund_requests(id,order_id,actor_id,amount_kopecks,prior_refunded_kopecks,status,operator_reason,selected_items)
         VALUES($1,$2,$3,$4,$5,'sending',$6,$7) ON CONFLICT DO NOTHING",
    ).bind(form.request_id).bind(order.id).bind(admin.user_id).bind(refund).bind(order.refunded_kopecks).bind(note).bind(selected)
        .execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    if reserved == 0 {
        return Ok(redirect);
    }

    let creds = super::cloud_checkout::payment_credentials(
        &state,
        order.npd_kkt,
        order.is_test,
        order.terminal_public_id.as_deref(),
    )
    .ok_or_else(|| AppError::BadRequest("Исходный терминал недоступен.".into()))?;
    let result = if provider_matches(&state, &creds, &order, transaction).await {
        let response = provider_call(
            &state,
            &creds,
            "payments/refund",
            payload,
            Some(form.request_id),
        )
        .await;
        match response {
            Some(data) if data["Success"] == true => {
                let id = transaction_value(&data["Model"]["TransactionId"]);
                ("sent", id)
            }
            Some(data) if data["Success"] == false => ("rejected", None),
            _ => ("review", None),
        }
    } else {
        // The refund endpoint was never called, so a later verified request is safe.
        ("rejected", None)
    };
    sqlx::query(
        "UPDATE cloudpayments_refund_requests SET status=$2,transaction_id=$3,updated_at=now()
         WHERE id=$1 AND status='sending'",
    )
    .bind(form.request_id)
    .bind(result.0)
    .bind(result.1)
    .execute(&state.db)
    .await?;
    Ok(redirect)
}

pub(super) fn money(value: &Value) -> Option<i64> {
    value
        .as_str()
        .map_or_else(|| amount(&value.to_string()), amount)
}

fn refund_payload(transaction: u64, refund: i64, total: i64, fiscal: &Value,
                  local_kkt: bool, npd_kkt: bool) -> Result<Value, AppError> {
    let mut payload = json!({"TransactionId": transaction, "Amount": decimal(refund)});
    if !local_kkt {
        payload["JsonData"] = if npd_kkt { json!({}) } else { refund_snapshot(fiscal, total, refund)? };
    }
    Ok(payload)
}

pub(super) fn refund_snapshot(
    original: &Value,
    total: i64,
    refund: i64,
) -> Result<Value, AppError> {
    let error =
        || AppError::BadRequest("Сумма возврата не согласуется с составом исходного чека.".into());
    let mut result = original.clone();
    let receipt = result
        .pointer_mut("/cloudpayments/customerReceipt")
        .ok_or_else(error)?;
    let items = receipt
        .get_mut("Items")
        .and_then(Value::as_array_mut)
        .ok_or_else(error)?;
    // A partial mixed refund needs an explicit per-line allocation. Never infer it.
    if items.len() > 1 {
        if total <= 0 || refund != total {
            return Err(error());
        }
        let mut sum = 0_i64;
        for line in items.iter() {
            let unit = money(&line["price"]).filter(|p| *p > 0).ok_or_else(error)?;
            let qty = line["quantity"]
                .as_i64()
                .filter(|n| *n > 0)
                .ok_or_else(error)?;
            let amount = unit.checked_mul(qty).ok_or_else(error)?;
            if money(&line["amount"]) != Some(amount) {
                return Err(error());
            }
            sum = sum.checked_add(amount).ok_or_else(error)?;
        }
        if sum != total || money(&receipt["amounts"]["electronic"]) != Some(total) {
            return Err(error());
        }
        return Ok(result);
    }
    let [item] = items.as_mut_slice() else {
        return Err(error());
    };
    let unit = money(&item["price"])
        .filter(|value| *value > 0)
        .ok_or_else(error)?;
    let count = item["quantity"]
        .as_i64()
        .filter(|count| *count > 0)
        .ok_or_else(error)?;
    if money(&item["amount"]) != Some(total)
        || unit.checked_mul(count) != Some(total)
        || refund <= 0
        || refund > total
    {
        return Err(error());
    }
    if count == 1 {
        item["price"] = json!(decimal(refund));
    } else if refund % unit == 0 {
        item["quantity"] = json!(refund / unit);
    } else {
        return Err(error());
    }
    item["amount"] = json!(decimal(refund));
    receipt["amounts"] = json!({"electronic":decimal(refund)});
    Ok(result)
}

pub(super) fn transaction_value(value: &Value) -> Option<String> {
    value
        .as_u64()
        .map(|id| id.to_string())
        .or_else(|| {
            value
                .as_str()
                .filter(|id| transaction_id(id))
                .map(str::to_owned)
        })
        .filter(|id| id != "0")
}

async fn provider_matches(
    state: &AppState,
    creds: &(String, String),
    order: &Order,
    transaction: u64,
) -> bool {
    let Some(result) = provider_call(
        state,
        creds,
        "payments/get",
        json!({"TransactionId":transaction}),
        None,
    )
    .await
    else {
        return false;
    };
    let model = &result["Model"];
    let mode = match &model["TestMode"] {
        Value::Bool(test) => Some(*test),
        Value::Number(test) => test.as_u64().filter(|v| *v <= 1).map(|v| v == 1),
        Value::String(test) if test == "1" || test == "0" => Some(test == "1"),
        _ => None,
    };
    result["Success"] == true
        && model["Status"] == "Completed"
        && mode == Some(order.is_test)
        && model["Currency"] == "RUB"
        && money(&model["Amount"]) == Some(order.total_kopecks)
        && transaction_value(&model["TransactionId"]).as_deref() == order.transaction.as_deref()
        && model["InvoiceId"]
            .as_str()
            .is_none_or(|id| id == order.id.to_string())
        && model["AccountId"]
            .as_str()
            .is_none_or(|id| id == order.buyer_id.to_string())
}

fn evidence<'a>(result:&'a Value,order:&Order,id:&str,value:i64)->Option<&'a Value>{
    let m=&result["Model"];
    if result["Success"]!=true || m["Type"]!=1 || m["TestMode"]!=order.is_test || m["Currency"]!="RUB"
        || transaction_value(&m["TransactionId"]).as_deref()!=Some(id)
        || transaction_value(&m["OriginalTransactionId"])?!=*order.transaction.as_ref()?
        || m["InvoiceId"]!=order.id.to_string() || money(&m["Amount"])!=Some(value) {return None}
    Some(m)
}

fn completed(result:&Value,order:&Order,id:&str,value:i64)->Option<String>{
    let m=evidence(result,order,id,value)?;
    if m["Status"]!="Completed" {return None}
    let stamp=m["ConfirmDateIso"].as_str()?;
    let utc=if stamp.len()==19 {format!("{stamp}Z")} else {stamp.to_owned()};
    super::npd::provider_time(Some(&utc))
}

// Lease one read-only lookup. No outbound call while holding an order lock.
pub(super) async fn reconcile(state:&AppState)->Result<(),AppError>{
    let job=sqlx::query_as::<_,(Uuid,Uuid,String,i64,i64)>("WITH candidate AS (
        SELECT id FROM cloudpayments_refund_requests
        WHERE status='sent' AND transaction_id IS NOT NULL AND created_at<now()-interval '2 minutes'
        AND (next_check IS NULL OR next_check<=now())
        ORDER BY next_check NULLS FIRST,id LIMIT 1 FOR UPDATE SKIP LOCKED)
        UPDATE cloudpayments_refund_requests r SET next_check=now()+CASE WHEN r.created_at<now()-interval '5 hours'
          THEN interval '30 minutes' ELSE interval '3 minutes' END
        FROM candidate c WHERE r.id=c.id RETURNING r.id,r.order_id,r.transaction_id,r.amount_kopecks,r.prior_refunded_kopecks")
        .fetch_optional(&state.db).await?;
    let Some((request,oid,id,value,prior))=job else{return Ok(())};
    let order=sqlx::query_as::<_,Order>(ORDER).bind(oid).fetch_one(&state.db).await?;
    let Some(creds)=super::cloud_checkout::payment_credentials(state,order.npd_kkt,order.is_test,order.terminal_public_id.as_deref()) else{return Ok(())};
    let Ok(transaction)=id.parse::<u64>() else{return Ok(())};
    let Ok(Some(result))=tokio::time::timeout(std::time::Duration::from_secs(8),
        provider_call(state,&creds,"payments/get",json!({"TransactionId":transaction}),None)).await else{return Ok(())};
    let Some(at)=completed(&result,&order,&id,value) else{return Ok(())};
    let mut tx=state.db.begin().await?;
    let locked=sqlx::query_as::<_,Order>(AssertSqlSafe(format!("{ORDER} FOR UPDATE OF o,p")))
        .bind(oid).fetch_one(&mut *tx).await?;
    if locked.terminal_public_id!=order.terminal_public_id || locked.npd_kkt!=order.npd_kkt
        || locked.local_kkt!=order.local_kkt || locked.refunded_kopecks!=prior || locked.status!="paid"
        || completed(&result,&locked,&id,value).is_none() {return Ok(())}
    let eligible=sqlx::query_scalar::<_,Uuid>("SELECT id FROM cloudpayments_refund_requests WHERE id=$1
        AND status='sent' AND order_id=$2 AND transaction_id=$3 AND amount_kopecks=$4 AND prior_refunded_kopecks=$5 FOR UPDATE")
        .bind(request).bind(oid).bind(&id).bind(value).bind(prior).fetch_optional(&mut *tx).await?;
    if eligible.is_some() && super::cloud_checkout::settle_verified(state,&mut tx,oid,&id,value,&at).await? {
        tx.commit().await?;
    }
    Ok(())
}

// Read-only evidence. Never submit another refund or post a receipt on a page view.
async fn refund_progress(state:&AppState, order:&Order, id:&str, value:i64) -> Option<&'static str> {
    let creds=super::cloud_checkout::payment_credentials(state,order.npd_kkt,order.is_test,order.terminal_public_id.as_deref())?;
    let result=provider_call(state,&creds,"payments/get",json!({"TransactionId":id.parse::<u64>().ok()?}),None).await?;
    let m=evidence(&result,order,id,value)?;
    match m["Status"].as_str()? {
        "Authorized"=>Some("Возврат авторизован. Обработка из дневного оборота может занять до 5 часов. Если время вышло, обратитесь в CloudPayments."),
        "Completed"=>Some("Банк завершил возврат. Ожидаем уведомления магазина. Если статус не меняется, проверьте доставку Refund."),
        "Declined"|"Cancelled"=>Some("Банк не завершил операцию. Требуется ручная сверка."),
        _=>None,
    }
}

pub(super) async fn provider_call(
    state: &AppState,
    creds: &(String, String),
    path: &str,
    payload: Value,
    request_id: Option<Uuid>,
) -> Option<Value> {
    let mut request = state
        .http
        .post(format!("https://api.cloudpayments.ru/{path}"))
        .basic_auth(&creds.0, Some(&creds.1))
        .json(&payload);
    if let Some(id) = request_id {
        request = request.header("X-Request-ID", id.to_string());
    }
    request
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_owner_can_refund_verified_mspos_pilot() {
        let owner = super::super::admin_access::OWNER;
        let mut order = Order {
            id: Uuid::nil(), buyer_id: Uuid::nil(), title: String::new(), status: "paid".into(),
            total_kopecks: 1000, refunded_kopecks: 0, is_test: false, smoke: true,
            terminal_public_id: None, transaction: None, fiscal: Value::Null,
            npd_kkt: false, local_kkt: true, mspos_confirmed: false,
        };
        assert!(order.pilot_block(owner).is_some());
        order.mspos_confirmed = true;
        assert!(order.pilot_block(owner).is_none());
        assert!(order.pilot_block(Uuid::nil()).is_some());
        order.total_kopecks = 2000;
        assert!(order.pilot_block(owner).is_none());
        assert!(order.pilot_block(Uuid::nil()).is_some());
        order.total_kopecks = 1001;
        assert!(order.pilot_block(owner).is_some());
        order.total_kopecks = 1000;
        order.transaction=Some("555".into());
        let reply=json!({"Success":true,"Model":{"InvoiceId":order.id,"Type":1,"TransactionId":123,
            "OriginalTransactionId":555,"TestMode":false,"Currency":"RUB","Amount":10.0,
            "Status":"Completed","ConfirmDateIso":"2020-01-02T03:04:05"}});
        assert!(completed(&reply,&order,"123",1000).is_some());
        for (field,bad) in [("Status",json!("Authorized")),("Type",json!(0)),("OriginalTransactionId",json!(444)),
            ("InvoiceId",json!("other")),("TestMode",json!(true)),("Amount",json!(20)),("Currency",json!("USD")),
            ("TransactionId",json!(222)),("ConfirmDateIso",Value::Null)] {
            let mut other=reply.clone();
            other["Model"][field]=bad;
            assert!(completed(&other,&order,"123",1000).is_none());
        }
        order.local_kkt = false;
        assert!(order.pilot_block(owner).is_some());
    }

    #[test]
    fn mspos_refund_is_acquiring_only() {
        let receipt = json!({"cloudpayments":{"customerReceipt":{"email":"private@example.org"}}});
        for (cents, rubles) in [(1000, 10.0), (375, 3.75)] {
            let body = refund_payload(123, cents, 1000, &receipt, true, false).unwrap();
            assert_eq!(body, json!({"TransactionId":123,"Amount":rubles}));
        }
    }

    #[test]
    fn mixed_full_refund_preserves_agent_and_advance() {
        let original = json!({"cloudpayments":{"customerReceipt":{"Items":[
            {"object":9,"method":4,"quantity":1,"price":70,"amount":70,"AgentSign":6},
            {"object":4,"method":1,"quantity":1,"price":30,"amount":30,"AgentSign":6}
        ],"amounts":{"electronic":100}}}});
        assert_eq!(refund_snapshot(&original, 10000, 10000).unwrap(), original);
        assert!(refund_snapshot(&original, 10000, 7000).is_err());
        assert!(refund_snapshot(&original, 9999, 9999).is_err());
    }

    #[test]
    fn refund_keeps_seller_tax_and_item_type() {
        let original = json!({"cloudpayments":{"customerReceipt":{"Items":[
            {"label":"Лицензия","price":490.0,"amount":490.0,"quantity":1,"method":4,"object":9,"vat":null}
        ],"taxationSystem":1,"email":"buyer@example.org","amounts":{"electronic":490.0}}}});
        let returned = refund_snapshot(&original, 49_000, 10_000).unwrap();
        let receipt = &returned["cloudpayments"]["customerReceipt"];
        assert_eq!(receipt["Items"][0]["price"], json!(100.0));
        assert_eq!(receipt["Items"][0]["object"], 9);
        assert!(receipt["Items"][0]["vat"].is_null());
        assert_eq!(receipt["taxationSystem"], 1);
        assert_eq!(receipt["amounts"]["electronic"], json!(100.0));
        assert!(refund_snapshot(&original, 49_000, 49_001).is_err());
    }
}
