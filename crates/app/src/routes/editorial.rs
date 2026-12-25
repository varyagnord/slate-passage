use super::{
    admin_access::OWNER,
    auth::{AdminSession, require_same_origin},
    visitor::no_store,
};
use crate::{
    error::{AppError, HtmlTemplate},
    services::{ai_provider, editorial},
    state::AppState,
};
use axum::{
    Form, Json,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::{Redirect, Response},
};
use miropencart_templates::EditorialPlanTemplate;
use serde::Deserialize;
use uuid::Uuid;

const SEARCH: &[(&str, &str)] = &[
    ("payment", "Как проверить оплату и статус заказа в OpenCart"),
    (
        "cache",
        "Как найти причину устаревшей страницы после очистки кеша",
    ),
    (
        "install",
        "Что проверить, если модуль не появился после установки",
    ),
    (
        "delivery",
        "Почему доставка недоступна на этапе оформления заказа",
    ),
    ("seo", "Как проверить индексацию страниц магазина"),
    ("login", "Как восстановить вход в магазин без потери данных"),
    (
        "notification",
        "Почему уведомления о заказе приходят дважды",
    ),
    (
        "image",
        "Как уменьшить вес изображений без потери читаемости",
    ),
    (
        "php",
        "Как проверить совместимость расширений с новой версией PHP",
    ),
];

#[derive(Deserialize)]
pub struct Signal {
    target: Option<String>,
    kind: String,
    subject: String,
}

pub async fn signal(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(event): Json<Signal>,
) -> Result<StatusCode, AppError> {
    require_same_origin(&s, &h)?;
    if !matches!(event.kind.as_str(), "view" | "module" | "end" | "search")
        || event.subject.is_empty()
        || event.subject.len() > 160
        || (event.kind == "search" && !SEARCH.iter().any(|(key, _)| *key == event.subject.strip_prefix("miss.").unwrap_or(&event.subject)))
    {
        return Err(AppError::BadRequest("Неизвестный показатель".into()));
    }
    if let Some(visitor)=super::promotion::visitor(&s, &h).await? {
        if event.kind=="module" && let Some(target)=event.target.as_deref().filter(|x|x.len()<=96) {
          sqlx::query("INSERT INTO press_visits(visitor_id,module_id,post_id)
           SELECT $1,m.id,p.id FROM blog_posts p JOIN modules m ON m.slug=$3 AND m.status='published' AND NOT m.is_demo
           WHERE p.slug=$2 AND p.is_published AND p.published_at<=now()
           AND (EXISTS(SELECT FROM blog_post_modules WHERE post_id=p.id AND module_id=m.id) OR EXISTS(SELECT FROM press_links WHERE post_id=p.id AND kind='module' AND target=m.id))
           AND NOT EXISTS(SELECT FROM press_visits WHERE visitor_id=$1 AND module_id=m.id AND post_id=p.id AND clicked_at>now()-interval '10 minutes')")
           .bind(visitor).bind(&event.subject).bind(target).execute(&s.db).await?;
        }
        sqlx::query("INSERT INTO editorial_daily(kind,subject)
   SELECT $1,$2 WHERE $1='search' OR EXISTS(SELECT FROM blog_posts WHERE slug=$2 AND is_published AND published_at<=now())
   ON CONFLICT(day,kind,subject) DO UPDATE SET hits=editorial_daily.hits+1")
   .bind(event.kind).bind(event.subject).execute(&s.db).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn owner(admin: &AdminSession) -> Result<(), AppError> {
    if admin.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

pub async fn desk(
    State(s): State<AppState>,
    Extension(admin): Extension<AdminSession>,
) -> Result<Response, AppError> {
    owner(&admin)?;
    render(&s, admin.user_id, None).await
}

async fn render(s: &AppState, user: Uuid, check: Option<String>) -> Result<Response, AppError> {
    let settings = ai_provider::settings(s).await?;
    let vector = editorial::available(s).await?;
    let (tasks,mut ideas,stats,(today,status))=tokio::try_join!(
 sqlx::query_as("SELECT p.id::text, to_char(due,'YYYY-MM-DD'),p.topic,p.revision, coalesce(p.draft_id::text,''),coalesce(d.status,''),
     due<(now() AT TIME ZONE 'Europe/Moscow')::date
     FROM editorial_plan p LEFT JOIN ai_blog_drafts d ON d.id=p.draft_id
     WHERE p.author_id=$1 AND NOT p.archived AND p.post_id IS NULL ORDER BY p.due,p.id LIMIT 100")
     .bind(user).fetch_all(&s.db),
 sqlx::query_as::<_,(String,String,i64)>("
     (SELECT 'Форум'::text,left(title,300),views_count::bigint FROM forum_topics
       WHERE NOT hidden AND replies_count=0 AND length(title)>=4 ORDER BY views_count DESC,last_post_at DESC LIMIT 6)
     UNION ALL SELECT 'Поиск',subject,sum(hits)::bigint FROM editorial_daily WHERE kind='search' AND subject NOT LIKE 'miss.%'
       AND day>=(now() AT TIME ZONE 'Europe/Moscow')::date-29 GROUP BY subject HAVING sum(hits)>=3
     UNION ALL SELECT 'Поддержка',category,count(*) FROM support_tickets WHERE created_at>=now()-interval '30 days'
       AND category IN ('order_dispute','moderation','payout','privacy_152fz','partnership') GROUP BY category HAVING count(*)>=3").fetch_all(&s.db),
 sqlx::query_as("WITH totals AS (SELECT subject,
   coalesce(sum(hits) FILTER(WHERE kind='view'),0)::bigint AS views,
   coalesce(sum(hits) FILTER(WHERE kind='end'),0)::bigint AS ends,
   coalesce(sum(hits) FILTER(WHERE kind='module'),0)::bigint AS clicks
   FROM editorial_daily WHERE day>=(now() AT TIME ZONE 'Europe/Moscow')::date-29 AND kind<>'search' GROUP BY subject)
   SELECT a.slug,a.title,coalesce(t.views,0),coalesce(t.ends,0),coalesce(t.clicks,0),
   EXISTS(SELECT FROM editorial_vectors v WHERE v.object_id=a.id AND v.model=$1 AND v.fingerprint=md5(a.body))
   FROM editorial_sources a LEFT JOIN totals t ON a.slug=t.subject ORDER BY coalesce(t.views,0) DESC,a.id DESC LIMIT 100")
   .bind(&settings.embedding_model).fetch_all(&s.db),
 sqlx::query_as("SELECT to_char(now() AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD'),
   coalesce((SELECT status FROM background_jobs WHERE job_type='editorial_index' ORDER BY id DESC LIMIT 1),'')").fetch_one(&s.db)
 )?;
    ideas.retain_mut(|(source, title, _)| {
        let next = match source.as_str() {
            "Форум" => return true,
            "Поиск" => SEARCH.iter().find(|(key, _)| *key == title).map(|p| p.1),
            _ => match title.as_str() {
                "payout" => Some("Как автору проверить статус выплаты"),
                "order_dispute" => Some("Как покупателю разобраться с возвратом за модуль"),
                "moderation" => Some("Как подготовить модуль к модерации"),
                "partnership" => Some("Как начать сотрудничество с площадкой"),
                "privacy_152fz" => Some("Как удалить личные данные из обращения в поддержку"),
                _ => None,
            },
        };
        if let Some(t) = next {
            *title = t.into();
            true
        } else {
            false
        }
    });
    ideas.sort_by(|a, b| a.0.cmp(&b.0).then(b.2.cmp(&a.2)));
    let mut matches = Vec::new();
    let mut message = String::new();
    let checked = check.unwrap_or_default();
    if !checked.is_empty() {
        if vector
            && stats
                .iter()
                .any(|r: &(String, String, i64, i64, i64, bool)| r.5)
        {
            match semantic(s, user, &checked).await {
                Ok(rows) => matches = rows,
                Err(_) => {
                    message = "Семантическая проверка недоступна. Проверьте лимит ИИ и шлюз.".into()
                }
            }
        }
        if matches.is_empty() {
            message.push_str(" Показано сходство слов в заголовках. Для поиска по смыслу проверьте индекс и модель.");
            matches=sqlx::query_as("SELECT slug,title,round((100*similarity(title,$1))::numeric)::text FROM editorial_sources ORDER BY similarity(title,$1) DESC,id LIMIT 4")
      .bind(&checked).fetch_all(&s.db).await?;
        } else {
            message =
                "Косинусное сходство по проиндексированным статьям. Это ориентир для редактора."
                    .into();
        }
    }
    Ok(no_store(HtmlTemplate(EditorialPlanTemplate {
        tasks,
        ideas,
        stats,
        today,
        status,
        matches,
        checked,
        message,
        drafts: settings.drafts,
        vector,
    })))
}

async fn semantic(
    s: &AppState,
    user: Uuid,
    topic: &str,
) -> Result<Vec<(String, String, String)>, AppError> {
    let ai = ai_provider::Provider::load(s).await?;
    if !ai.settings.vector
        || !ai_provider::reserve(s, &ai.settings, Some(user), topic.len() as i64).await?
    {
        return Err(AppError::Forbidden);
    }
    let v = ai
        .embeddings(
            &format!("blog-check-{}", Uuid::now_v7()),
            &[topic.to_owned()],
        )
        .await?;
    Ok(sqlx::query_as("WITH scored AS (
    SELECT a.slug,a.title,CASE WHEN cardinality(v.embedding)=cardinality($2::real[]) THEN
      1-(v.embedding::vector <=> $2::real[]::vector) END AS score
    FROM editorial_sources a JOIN editorial_vectors v ON v.object_id=a.id AND v.fingerprint=md5(a.body) WHERE v.model=$1)
    SELECT slug,title,round((score*100)::numeric)::text FROM scored WHERE score IS NOT NULL ORDER BY score DESC,slug LIMIT 4")
    .bind(&ai.settings.embedding_model).bind(&v[0]).fetch_all(&s.db).await?)
}

#[derive(Deserialize)]
pub struct Change {
    action: String,
    id: Option<Uuid>,
    revision: Option<i64>,
    due: Option<String>,
    topic: Option<String>,
}

pub async fn update(
    State(s): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Change>,
) -> Result<Response, AppError> {
    owner(&admin)?;
    require_same_origin(&s, &headers)?;
    let user = admin.user_id;
    let topic = f.topic.as_deref().unwrap_or_default().trim();
    let due = f.due.as_deref().unwrap_or_default();
    if matches!(f.action.as_str(), "add" | "check") && !(4..=300).contains(&topic.chars().count()) {
        return Err(AppError::BadRequest(
            "Введите тему от 4 до 300 символов".into(),
        ));
    }
    if matches!(f.action.as_str(),"add"|"move") && (due.len()!=10 || !sqlx::query_scalar::<_,bool>("SELECT CASE WHEN $1 ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' AND pg_input_is_valid($1,'date') THEN $1::text::date BETWEEN DATE '2020-01-01' AND DATE '2100-12-31' ELSE false END").bind(due).fetch_one(&s.db).await?){
    return Err(AppError::BadRequest("Укажите дату в календаре".into()));
 }
    if f.action=="add" {
        let near=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM editorial_plan WHERE author_id=$1 AND NOT archived AND similarity(lower(topic),lower($2))>0.68)").bind(user).bind(topic).fetch_one(&s.db).await?;
        if near{return Err(AppError::BadRequest("Похожая тема уже есть в плане. Уточните задачу для читателя.".into()));}
        if editorial::available(&s).await? && let Ok(found)=semantic(&s,user,topic).await && found.first().is_some_and(|x|x.2.parse::<i32>().unwrap_or_default()>=90){
          return Err(AppError::BadRequest(format!("Похожая статья уже опубликована «{}». Уточните тему.",found[0].1)));
        }
    }
    let changed=match f.action.as_str(){
   "check"=>return render(&s,user,Some(topic.into())).await,
   "sync" if editorial::available(&s).await?=>{
     let mut tx=s.db.begin().await?;
     editorial::enqueue(&mut tx).await?;
     tx.commit().await?;
     1
   }
   "add"=>sqlx::query("INSERT INTO editorial_plan(author_id,topic,due) VALUES ($1,$2,$3::text::date) ON CONFLICT DO NOTHING")
    .bind(user).bind(topic).bind(due).execute(&s.db).await?.rows_affected(),
   "move"|"archive"=>sqlx::query("UPDATE editorial_plan SET revision=revision+1,archived=$4,due=CASE WHEN $4 THEN due ELSE $5::text::date END
      WHERE id=$1 AND revision=$2 AND author_id=$3 AND NOT archived AND post_id IS NULL")
      .bind(f.id).bind(f.revision).bind(user).bind(f.action=="archive").bind(due).execute(&s.db).await?.rows_affected(),
   _=>return Err(AppError::BadRequest("Проверьте выбранное действие".into())),
 };
    if changed != 1 {
        return Err(AppError::EditConflict);
    }
    Ok(no_store(Redirect::to("/admin/blog/plan")))
}

pub async fn growth(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
) -> Result<Response, AppError> {
    owner(&admin)?;
    let metrics = sqlx::query_as(include_str!("growth.sql"))
        .bind(OWNER)
        .fetch_all(&state.db)
        .await?;
    let topics = sqlx::query_as::<_, (String, i64)>(
        "SELECT substr(subject,6),sum(hits)::bigint FROM editorial_daily
         WHERE kind='search' AND subject LIKE 'miss.%'
           AND day>=(now() AT TIME ZONE 'Europe/Moscow')::date-29
         GROUP BY subject ORDER BY sum(hits) DESC,subject",
    )
    .fetch_all(&state.db)
    .await?;
    let demand = topics.into_iter().filter_map(|(key, count)| {
        SEARCH.iter().find(|(code, _)| *code == key).map(|(_, title)| (*title, count))
    }).collect();
    let (cohorts, module_conversions, transfer_funnel, program50_used) = tokio::try_join!(
        super::growth_program::load_cohorts(&state),
        super::growth_program::load_module_conversions(&state),
        super::growth_program::load_transfer_funnel(&state),
        async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*)::bigint FROM author_launch_program WHERE status IN ('invited', 'active', 'completed')",
            )
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from)
        }
    )?;
    Ok(no_store(HtmlTemplate(miropencart_templates::GrowthReportTemplate {
        metrics,
        demand,
        cohorts,
        module_conversions,
        transfer_funnel,
        program50_used,
    })))
}
