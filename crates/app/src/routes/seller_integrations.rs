use axum::{
    Form,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{Redirect, Response},
};
use miropencart_templates::{
    ForensicCheckRow, IntegrationConfig, IntegrationDelivery, IntegrationText, IntegrationToken,
    SellerIntegrationTemplate,
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{
    auth::{AdminSession, require_same_origin},
    seller_products, visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::{auth, seller_integrations as hooks},
    state::AppState,
};

async fn view(
    state: &AppState,
    owner: Uuid,
    module: Uuid,
    lang: String,
    prefix: &str,
    secret: Option<String>,
    terms_saved: bool,
) -> Result<Response, AppError> {
    let (title,builtin,deferred,watermark,update_months,support_months,paid_module):(String,bool,bool,bool,i16,i16,bool) =
        sqlx::query_as("SELECT title, licensing_mode='builtin_ed25519', allow_deferred_domains,watermark_enabled,coalesce(update_months,0::smallint),support_months,NOT is_free FROM modules WHERE id=$1 AND seller_id=$2")
            .bind(module)
            .bind(owner)
            .fetch_optional(&state.db)
            .await?
            .ok_or(AppError::NotFound)?;
    let config_fut = async {
        let row: Option<(String,bool,bool,bool,bool,bool,bool,String,bool)> = sqlx::query_as(
            "SELECT endpoint,enabled,send_amounts,send_domains,collect_domains,collect_test_domains,send_subscription_events,reply_template,
                    secret_ciphertext IS NOT NULL FROM seller_module_integrations WHERE module_id=$1",
        )
        .bind(module)
        .fetch_optional(&state.db)
        .await?;
        Ok::<_, AppError>(row)
    };
    let deliveries_fut = async {
        let rows = sqlx::query_as::<_,(Uuid,String,String,i32,String,String,String,Option<i32>,String)>(
            "SELECT d.id,d.event_type,d.status,d.attempts,
                    to_char(d.occurred_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),
                    CASE WHEN d.status='queued' THEN to_char(d.next_attempt AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI') ELSE '' END,
                    coalesce(a.result,''),a.http_status,
                    coalesce((SELECT string_agg(concat(x.attempt,' · ',to_char(x.started_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),
                        ' · ',x.result,CASE WHEN x.http_status IS NULL THEN '' ELSE ' · HTTP '||x.http_status END),
                        E'\\n' ORDER BY x.attempt DESC)
                      FROM (SELECT attempt, started_at, result, http_status FROM seller_webhook_attempts WHERE delivery_id=d.id ORDER BY attempt DESC LIMIT 20) x),'')
             FROM seller_webhook_deliveries d LEFT JOIN seller_webhook_attempts a ON a.delivery_id=d.id AND a.attempt=d.attempts
             WHERE d.module_id=$1 AND d.seller_id=$2 ORDER BY d.occurred_at DESC LIMIT 25",
        )
        .bind(module)
        .bind(owner)
        .fetch_all(&state.db)
        .await?;
        Ok::<_, AppError>(rows)
    };
    let tokens_fut = async {
        let rows = sqlx::query_as::<_,(Uuid,String,bool,bool,bool,String,bool)>(
            "SELECT id,label,allow_edit,allow_releases,allow_messages,
             to_char(expires_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY'),revoked_at IS NULL AND expires_at>now()
             FROM seller_api_tokens WHERE module_id=$1 AND seller_id=$2 ORDER BY created_at DESC LIMIT 24",
        )
        .bind(module)
        .bind(owner)
        .fetch_all(&state.db)
        .await?;
        Ok::<_, AppError>(rows)
    };
    let plans_fut = async {
    let plans: Vec<miropencart_templates::PlanPreview> = sqlx::query_as::<_, (String,String,String,i64,String,bool,bool,String,i64,Vec<String>)>(
        "SELECT p.id::text,p.title,p.code,p.price_kopecks/100,
         CASE p.interval_unit WHEN 'monthly' THEN 'месяц' WHEN 'quarterly' THEN 'квартал' WHEN 'yearly' THEN 'год' ELSE billing_months(p.interval_unit)::text||' мес.' END,
         p.enabled,p.recommended,p.description,
         (SELECT count(*) FROM module_subscriptions s WHERE s.plan_id=p.id AND s.status IN ('active','trialing','past_due')),
         ARRAY(SELECT
           CASE WHEN l->>'object'='9' THEN CASE WHEN p.billing_model='active_license'
                THEN 'Право использования ПО' ELSE 'Права на обновления' END || ' · РИД, полный расчёт'
                ELSE 'Поддержка · услуга, предоплата 100%' END
            || ' · ' || ((l->>'amount_kopecks')::bigint/100)::text || ' ₽'
           FROM jsonb_array_elements(subscription_lines(m.title,p.billing_model,p.price_kopecks,p.support_kopecks,now(),
              now()+make_interval(months=>billing_months(p.interval_unit)))) l) || CASE WHEN p.service_code IS NULL THEN ARRAY[]::text[] ELSE ARRAY[p.service_scope,'Ежемесячный зачёт · этапов '||billing_months(p.interval_unit)||' · экономия '||((b.price_kopecks*billing_months(p.interval_unit)-p.price_kopecks)/100)::text||' ₽'] || CASE WHEN EXISTS (SELECT FROM module_subscription_plans x WHERE x.module_id=p.module_id AND x.service_code=p.service_code AND x.seller_id=p.seller_id AND billing_months(p.interval_unit)%billing_months(x.interval_unit)=0 AND x.price_kopecks*(billing_months(p.interval_unit)/billing_months(x.interval_unit))<p.price_kopecks AND x.updated_at=p.updated_at) THEN ARRAY['Проверьте цену. Несколько коротких периодов обойдутся дешевле.'] ELSE ARRAY[]::text[] END END
         FROM module_subscription_plans p JOIN modules m ON m.id=p.module_id AND m.seller_id=p.seller_id
         LEFT JOIN module_subscription_plans b ON b.module_id=p.module_id AND b.service_code=p.service_code AND b.interval_unit='monthly' AND b.seller_id=p.seller_id WHERE p.module_id=$1 AND p.seller_id=$2 ORDER BY p.service_code,billing_months(p.interval_unit),p.id")
        .bind(module).bind(owner).fetch_all(&state.db).await?
        .into_iter().map(|(id,title,code,amount,interval,enabled,recommended,description,subscribers_count,lines)|miropencart_templates::PlanPreview{
           id,title,code,amount,interval,enabled,recommended,description,subscribers_count,lines
        }).collect();
        Ok::<_, AppError>(plans)
    };
    let wm_fut = async {
        crate::services::archive_watermark::load_runtime_cached(state).await
    };
    let forensic_fut = async {
        let rows: Vec<(Uuid, String, String, i16, Vec<String>, String, String, String)> = sqlx::query_as(
            "SELECT c.id, c.uploaded_filename,
                    to_char(c.created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM.YYYY HH24:MI'),
                    c.confidence_pct, c.matched_channels,
                    coalesce(u.display_name, ''),
                    coalesce(w.order_id::text, ''),
                    coalesce(w.version, '')
             FROM archive_forensic_checks c
             LEFT JOIN archive_watermark_issues w ON w.id = c.matched_issue_id
             LEFT JOIN users u ON u.id = w.buyer_id
             WHERE c.module_id = $1
             ORDER BY c.created_at DESC
             LIMIT 10",
        )
        .bind(module)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
        Ok::<_, AppError>(rows)
    };
    let autopay_fut = async {
        Ok::<_, AppError>(crate::services::subscription_billing::load_policy(&state.db).await.autopay_allowed())
    };

    let (config, raw_deliveries, raw_tokens, plans, wm_rt, raw_forensic, sub_autopay_ready) =
        tokio::try_join!(
            config_fut,
            deliveries_fut,
            tokens_fut,
            plans_fut,
            wm_fut,
            forensic_fut,
            autopay_fut
        )?;

    let (endpoint, enabled, amounts, domains, collect, test_domains, subscription_events, reply, has_secret) = config
        .unwrap_or_else(|| {
            (
                String::new(),
                false,
                true,
                true,
                false,
                false,
                true,
                String::new(),
                false,
            )
        });
    let deliveries: Vec<IntegrationDelivery> = raw_deliveries
        .into_iter()
        .map(|(id,event,status,count,at,next,result,http,log)| IntegrationDelivery {
            id:id.to_string(),event,retryable:matches!(status.as_str(),"queued"|"failed"),status,count,at,next,result,http:http.map_or(String::new(),|code|code.to_string()),log
        })
        .collect();
    let tokens: Vec<IntegrationToken> = raw_tokens
        .into_iter()
        .map(|(id,label,edit,releases,messages,expiry,active)|IntegrationToken{id:id.to_string(),label,edit,releases,messages,expiry,active})
        .collect();
    let origin = state.config.primary_origin.as_str().trim_end_matches('/');
    let resource = format!("{origin}/api/v1/seller/modules/{module}");
    let command = format!(
        r###"# 1. Получить карточку и актуальный ETag
curl -fsS -D headers.txt -H "Authorization: Bearer $MIROPENCART_TOKEN" '{resource}'
ETAG=$(awk 'tolower($1)=="etag:" {{gsub(/\r/,"",$2); print $2}}' headers.txt)

# 2. Обновить цену, SEO и список изменений
curl -fsS -X PATCH '{resource}' \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: change-001" -H "Content-Type: application/json" \
  -D headers.txt --data '{{"price_kopecks":90000,"changelog_md":"## 2.0.0\n- Новая версия"}}'
ETAG=$(awk 'tolower($1)=="etag:" {{gsub(/\r/,"",$2); print $2}}' headers.txt)

# 3. Галерея: загрузить скриншот, переставить/изменить alt, сменить обложку и удалить
curl -fsS -H "Authorization: Bearer $MIROPENCART_TOKEN" '{resource}/gallery'
curl -fsS -X POST '{resource}/gallery/images' \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: img-001" -D headers.txt \
  -F 'file=@screen-1.png' -F 'alt=Настройки модуля в OpenCart' -F 'position=0' -F 'set_as_cover=true'
ETAG=$(awk 'tolower($1)=="etag:" {{gsub(/\r/,"",$2); print $2}}' headers.txt)

curl -fsS -X PATCH '{resource}/gallery/images/MEDIA_ID' \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: img-patch-001" -H "Content-Type: application/json" \
  -D headers.txt --data '{{"alt":"Обновлённая подпись","position":1}}'
ETAG=$(awk 'tolower($1)=="etag:" {{gsub(/\r/,"",$2); print $2}}' headers.txt)

curl -fsS -X DELETE '{resource}/gallery/images/MEDIA_ID' \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: img-del-001" -D headers.txt
ETAG=$(awk 'tolower($1)=="etag:" {{gsub(/\r/,"",$2); print $2}}' headers.txt)

# 4. Релизы: список, загрузка нового и переключение активной версии (откат)
curl -fsS -H "Authorization: Bearer $MIROPENCART_TOKEN" '{resource}/releases'
curl -fsS -X POST '{resource}/releases' \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: release-2.0.0" -D headers.txt \
  -F 'version=2.0.0' -F 'label=OpenCart 3' -F 'file=@module.zip' \
  -F 'changes={{"make_current":true,"price_kopecks":90000}}'
ETAG=$(awk 'tolower($1)=="etag:" {{gsub(/\r/,"",$2); print $2}}' headers.txt)

curl -fsS -X POST '{resource}/releases/RELEASE_ID/activate' \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" -H "If-Match: $ETAG" \
  -H "Idempotency-Key: activate-2.0.0"

# 5. Личное сообщение покупателю по оплаченной позиции
curl -fsS '{resource}/purchases/ITEM_ID/messages' \
  -H "Authorization: Bearer $MIROPENCART_TOKEN" \
  -H "Idempotency-Key: license-001" -H "Content-Type: application/json" \
  --data '{{"message":"Activation key: EXAMPLE","lang":"en"}}'"###
    );
    let sample=serde_json::to_string_pretty(&json!({
        "id":"00000000-0000-7000-8000-000000000003","type":"webhook.test","occurred_at":"2026-12-07T12:00:00Z",
        "test":true,"version":1,"data":hooks::sample(module,amounts,domains)
    })).map_err(anyhow::Error::from)?;
    let text = IntegrationText::for_lang(&lang);
    let forensic_checks: Vec<ForensicCheckRow> = raw_forensic
        .into_iter()
        .map(|(id, filename, checked_at, confidence_pct, channels, buyer_name, order_id, version)| ForensicCheckRow {
            id: id.to_string(),
            filename,
            checked_at,
            module_title: String::new(),
            confidence_pct,
            channels_count: channels.len(),
            buyer_name,
            order_id,
            version,
        })
        .collect();
    Ok(visitor::no_store(HtmlTemplate(SellerIntegrationTemplate {
        plans,
        sub_acquiring_ready: crate::services::subscription_billing::acquiring_ready(&state),
        sub_kassir_ready: crate::services::subscription_billing::kassir_ready(&state),
        sub_autopay_ready,
        update_months,support_months,paid_module,terms_saved,
        watermark_key_ready: wm_rt.active_key.is_some(),
        watermark_global_enforced: wm_rt.enforce_all_paid,
        forensic_checks,
        lang,
        module: module.to_string(),
        title,
        text,
        prefix: prefix.into(),
        config: IntegrationConfig {
            builtin,deferred,watermark,
            endpoint,
            enabled,
            amounts,
            domains,
            collect,
            test_domains,
            subscription_events,
            reply,
            has_secret,
        },
        tokens,
        deliveries,
        secret: secret.unwrap_or_default(),
        sample,
        command,
    })))
}

#[derive(Deserialize)]
pub(super) struct SettingsNotice {
    saved: Option<String>,
}

pub(super) async fn settings(
    axum::extract::Query(notice): axum::extract::Query<SettingsNotice>,
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<Response, AppError> {
    let (owner, prefix) = seller_products::actor(&state, &headers, admin).await?;
    view(&state, owner, module, lang, prefix, None,notice.saved.as_deref()==Some("terms")).await
}

#[derive(Deserialize)]
pub(super) struct SettingsForm {
    action: String,
    builtin: Option<String>,
    deferred: Option<String>,
    watermark: Option<String>,
    #[serde(default)]
    endpoint: String,
    enabled: Option<String>,
    amounts: Option<String>,
    domains: Option<String>,
    collect: Option<String>,
    test_domains: Option<String>,
    subscription_events: Option<String>,
    #[serde(default)]
    reply: String,
    #[serde(default)]
    label: String,
    edit: Option<String>,
    releases: Option<String>,
    messages: Option<String>,
    id: Option<Uuid>,
}

pub(super) async fn change(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Path(module): Path<Uuid>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
    Form(form): Form<SettingsForm>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    let (owner, prefix) = seller_products::actor(&state, &headers, admin).await?;
    let limits = match form.action.as_str() {
        "test" => Some((5, 600)),
        "retry" => Some((15, 600)),
        "rotate" | "token" => Some((10, 3600)),
        _ => None,
    };
    if let Some((count, seconds)) = limits
        && !auth::permit(
            &state.db,
            &format!("seller-integration:{}", form.action),
            &owner.to_string(),
            count,
            seconds,
        )
        .await?
    {
        return Ok(visitor::no_store((
            StatusCode::TOO_MANY_REQUESTS,
            "Попробуйте немного позже.",
        )));
    }
    let mut tx = state.db.begin().await?;
    let owned: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM modules WHERE id=$1 AND seller_id=$2 FOR UPDATE")
            .bind(module)
            .bind(owner)
            .fetch_optional(&mut *tx)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
    let mut secret = None;
    match form.action.as_str() {
        "license_settings" => {
            if form.builtin.is_some() {
                crate::services::service_key("LICENSING_MASTER_KEY")?;
            }
            if form.watermark.is_some() && !crate::services::archive_watermark::is_key_ready(&state.db).await {
                return Err(AppError::BadRequest(
                    "Мастер-ключ маркировки ещё не настроен администратором в разделе «Безопасность → Защита архивов».".into(),
                ));
            }
            let changed=sqlx::query("UPDATE modules SET
                licensing_mode=CASE WHEN $2 THEN 'builtin_ed25519' WHEN licensing_mode='builtin_ed25519' THEN 'disabled' ELSE licensing_mode END,
                allow_deferred_domains=$2 AND $3,watermark_enabled=$4,updated_at=now()
                WHERE id=$1 AND (NOT $2 OR (activation_sku IS NULL AND licensing_mode<>'seller_webhook'))")
                .bind(module).bind(form.builtin.is_some()).bind(form.deferred.is_some()).bind(form.watermark.is_some())
                .execute(&mut *tx).await?;
            if changed.rows_affected()!=1 {
                return Err(AppError::BadRequest("Модуль использует внешнюю активацию".into()));
            }
        }
        "save" => {
            let url = form.endpoint.trim();
            let url = if url.is_empty() {
                String::new()
            } else {
                hooks::endpoint(url)?.to_string()
            };
            let reply = form.reply.trim();
            if reply.chars().count() > 1500 {
                return Err(AppError::BadRequest("Шаблон длиннее 1500 символов".into()));
            }
            if form.enabled.is_some() {
                let ready:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM seller_module_integrations WHERE module_id=$1 AND secret_ciphertext IS NOT NULL)")
                    .bind(module).fetch_one(&mut *tx).await?;
                if !ready || url.is_empty() {
                    return Err(AppError::BadRequest(
                        "Сохраните адрес и выпустите секрет подписи.".into(),
                    ));
                }
            }
            sqlx::query(
                "INSERT INTO seller_module_integrations(module_id,endpoint,enabled,send_amounts,send_domains,collect_domains,collect_test_domains,send_subscription_events,reply_template,reply_lang)
                 VALUES($1,$2,false,$4,$5,$6,$7,$8,$9,$10)
                 ON CONFLICT(module_id) DO UPDATE SET endpoint=excluded.endpoint,enabled=$3,send_amounts=excluded.send_amounts,
                   send_domains=excluded.send_domains,collect_domains=excluded.collect_domains,collect_test_domains=excluded.collect_test_domains,
                   send_subscription_events=excluded.send_subscription_events,
                   reply_template=excluded.reply_template,reply_lang=excluded.reply_lang,
                   endpoint_generation=CASE WHEN seller_module_integrations.endpoint<>excluded.endpoint
                     THEN uuidv7() ELSE seller_module_integrations.endpoint_generation END",
            ).bind(module).bind(url).bind(form.enabled.is_some()).bind(form.amounts.is_some()).bind(form.domains.is_some())
                .bind(form.collect.is_some() || form.test_domains.is_some()).bind(form.test_domains.is_some())
                .bind(form.subscription_events.is_some())
                .bind(reply).bind(&lang).execute(&mut *tx).await?;
        }
        "rotate" => {
            let value = hooks::new_secret()?;
            let sealed = hooks::seal(&value)?;
            sqlx::query(
                "INSERT INTO seller_module_integrations(module_id,secret_ciphertext) VALUES($1,$2)
                 ON CONFLICT(module_id) DO UPDATE SET previous_secret=seller_module_integrations.secret_ciphertext,
                  previous_secret_until=now()+interval '24 hours',secret_ciphertext=excluded.secret_ciphertext"
            ).bind(module).bind(sealed).execute(&mut *tx).await?;
            secret = Some(value);
        }
        "test" => {
            let config:Option<(Uuid,bool,bool)>=sqlx::query_as(
                "SELECT endpoint_generation,send_amounts,send_domains FROM seller_module_integrations
                 WHERE module_id=$1 AND endpoint<>'' AND secret_ciphertext IS NOT NULL",
            ).bind(module).fetch_optional(&mut *tx).await?;
            let Some((generation, amounts, domains)) = config else {
                return Err(AppError::BadRequest(
                    "Сначала сохраните HTTPS-адрес и выпустите секрет.".into(),
                ));
            };
            sqlx::query(
                "INSERT INTO seller_webhook_deliveries(module_id,seller_id,event_type,event_key,endpoint_generation,payload)
                 VALUES($1,$2,'webhook.test',$3,$4,$5)",
            ).bind(module).bind(owner).bind(Uuid::now_v7().to_string()).bind(generation)
                .bind(hooks::sample(module,amounts,domains)).execute(&mut *tx).await?;
        }
        "retry" => {
            let result=sqlx::query(
                "UPDATE seller_webhook_deliveries d SET status='queued',next_attempt=now(),attempts_since_retry=0,finished_at=NULL
                 FROM seller_module_integrations s WHERE d.id=$1 AND d.module_id=$2 AND d.seller_id=$3
                   AND s.module_id=d.module_id AND s.endpoint_generation=d.endpoint_generation
                   AND (s.enabled OR d.event_type='webhook.test') AND d.status IN ('failed','queued')",
            ).bind(form.id).bind(module).bind(owner).execute(&mut *tx).await?;
            if result.rows_affected() != 1 {
                return Err(AppError::NotFound);
            }
        }
        "token" => {
            let label = form.label.trim();
            if label.is_empty()
                || label.chars().count() > 80
                || (form.edit.is_none() && form.releases.is_none() && form.messages.is_none())
            {
                return Err(AppError::BadRequest(
                    "Укажите имя токена и хотя бы одно право.".into(),
                ));
            }
            let count:i64=sqlx::query_scalar(
                "SELECT count(*) FROM seller_api_tokens WHERE module_id=$1 AND seller_id=$2 AND revoked_at IS NULL AND expires_at>now()",
            ).bind(module).bind(owner).fetch_one(&mut *tx).await?;
            if count >= 20 {
                return Err(AppError::BadRequest(
                    "Отзовите неиспользуемый токен.".into(),
                ));
            }
            let token = auth::issue_token()?;
            let hash = auth::token_hash(&token)
                .ok_or_else(|| anyhow::anyhow!("Failed to encode seller token"))?;
            sqlx::query(
                "INSERT INTO seller_api_tokens(module_id,seller_id,label,key_hash,allow_edit,allow_releases,allow_messages)
                 VALUES($1,$2,$3,$4,$5,$6,$7)",
            ).bind(module).bind(owner).bind(label).bind(hash.as_slice()).bind(form.edit.is_some())
                .bind(form.releases.is_some()).bind(form.messages.is_some()).execute(&mut *tx).await?;
            secret = Some(format!("mcp_{token}"));
        }
        "revoke" => {
            let result=sqlx::query("UPDATE seller_api_tokens SET revoked_at=now() WHERE id=$1 AND module_id=$2 AND seller_id=$3 AND revoked_at IS NULL")
                .bind(form.id).bind(module).bind(owner).execute(&mut *tx).await?;
            if result.rows_affected() != 1 {
                return Err(AppError::NotFound);
            }
        }
        _ => return Err(AppError::BadRequest("Неизвестное действие".into())),
    }
    tx.commit().await?;
    if secret.is_some() {
        return view(&state, owner, module, lang, prefix, secret,false).await;
    }
    Ok(visitor::no_store(Redirect::to(&format!(
        "{prefix}/{module}/integrations"
    ))))
}

pub(super) async fn php(
    State(state): State<AppState>,
    headers: HeaderMap,
    admin: Option<Extension<AdminSession>>,
) -> Result<Response, AppError> {
    seller_products::actor(&state, &headers, admin).await?;
    Ok(visitor::no_store((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=miropencart-webhook.php",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("../../../../integrations/php/miropencart-webhook.php"),
    )))
}
