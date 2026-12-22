use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::ai_provider,
    state::AppState,
};
use axum::{
    Extension, Form,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{NewsConfig, NewsRun, NewsroomTemplate};
use sqlx::types::Json;

pub async fn desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
) -> Result<impl IntoResponse, AppError> {
    let (revision,Json(c),password,key)=sqlx::query_as::<_,(i64,Json<NewsConfig>,bool,bool)>("SELECT revision, config, mail_secret IS NOT NULL,search_secret IS NOT NULL FROM newsroom").fetch_one(&state.db).await?;
    let rows=sqlx::query_as::<_,(String,String,String,String,serde_json::Value)>("SELECT to_char(created_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),CASE status WHEN 'failed' THEN 'Ошибка' WHEN 'running' THEN 'В работе' WHEN 'queued' THEN 'В очереди' WHEN 'done' THEN CASE WHEN mode='preview' THEN 'Обзор' WHEN draft_id IS NULL THEN 'Пропуск' ELSE 'Черновик' END END,note,CASE WHEN owner_id=$1 THEN coalesce(draft_id::text,'') ELSE '' END,sources FROM newsroom_runs ORDER BY created_at DESC LIMIT 20").bind(admin.user_id).fetch_all(&state.db).await?.into_iter().map(|(time,status,note,draft,items)| NewsRun{time,status,note,draft,sources:items.as_array().into_iter().flatten().map(|a|(a["url"].as_str().unwrap_or_default().into(),a["title"].as_str().unwrap_or_default().into(),format!("{}{} · {}",if a["selected"]==true {"Выбран · "}else{""},a["date"].as_str().unwrap_or_default(),a["channel"].as_str().unwrap_or_default()),a["quote"].as_str().unwrap_or_default().into())).collect()}).collect();
    Ok(HtmlTemplate(NewsroomTemplate {
        lang,
        revision,
        c,
        password,
        key,
        rows,
    }))
}

#[derive(serde::Deserialize)]
pub struct FormData {
    revision: i64,
    action: String,
    password: Option<String>,
    key: Option<String>,
    forget_password: Option<String>,
    forget_key: Option<String>,
    #[serde(default)]
    daily: bool,
    #[serde(default)] covers: bool,
    #[serde(default)] follow:bool,
    hour: Option<i32>,
    days: Option<i32>,
    #[serde(default)]
    mail: bool,
    host: Option<String>,
    senders: Option<String>,
    #[serde(default)]
    web: bool,
    #[serde(default)] plan_query: bool,
    #[serde(default)]
    yandex: bool,
    folder: Option<String>,
    query: Option<String>,
    rules: Option<String>,
    feeds: Option<String>,
    links: Option<String>,
    instructions: Option<String>,
}
pub async fn save(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<FormData>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let mut tx = state.db.begin().await?;
    let Some((has_mail,has_key,old_host))=sqlx::query_as::<_,(bool,bool,String)>("SELECT mail_secret IS NOT NULL,search_secret IS NOT NULL,config->>'host' FROM newsroom WHERE revision=$1 FOR UPDATE").bind(f.revision).fetch_optional(&mut *tx).await? else{return Err(AppError::EditConflict)};
    let bad = || {
        AppError::BadRequest(
            "Проверьте адреса, ключи выбранных источников, период и правила редакции.".into(),
        )
    };
    match f.action.as_str(){
 "preview"|"draft"=>{
 if sqlx::query("INSERT INTO newsroom_runs(owner_id,revision,mode) VALUES($1,$2,$3) ON CONFLICT DO NOTHING").bind(admin.user_id).bind(f.revision).bind(f.action).execute(&mut *tx).await?.rows_affected()==0{return Err(AppError::BadRequest("Редакция уже выполняет задание. Обновите журнал через минуту.".into()))}
 },
 "save"=>{
 let c=NewsConfig{follow:f.follow,covers:f.covers,daily:f.daily,hour:f.hour.ok_or_else(bad)?,days:f.days.ok_or_else(bad)?,mail:f.mail,host:f.host.ok_or_else(bad)?,senders:f.senders.unwrap_or_default(),web:f.web,plan_query:f.plan_query,yandex:f.yandex,folder:f.folder.unwrap_or_default(),query:f.query.unwrap_or_default(),rules:f.rules.ok_or_else(bad)?,feeds:f.feeds.unwrap_or_default(),links:f.links.unwrap_or_default(),instructions:f.instructions.ok_or_else(bad)?};
 let secret=|s:Option<String>|s.filter(|s|!s.is_empty()).map(|s|ai_provider::seal(&s).map_err(|_|bad())).transpose();
 let pass=secret(f.password)?;let key=secret(f.key)?;
 let fp=f.forget_password.is_some();let fk=f.forget_key.is_some();
 if has_mail && c.host!=old_host && pass.is_none() && !fp {
 return Err(AppError::BadRequest("При смене почтового сервера введите новый пароль или удалите сохранённый.".into()))
 }
 if !(0..24).contains(&c.hour)||!(1..=90).contains(&c.days)||c.instructions.trim().is_empty()||c.instructions.len()>8000||c.rules.trim().is_empty()||c.rules.split_whitespace().count()>60||c.rules.split_whitespace().any(|r|!r.contains('.')||r.contains("://")||r.contains('*'))||c.feeds.split_whitespace().count()>20||c.links.split_whitespace().count()>15||c.feeds.split_whitespace().chain(c.links.split_whitespace()).any(|x|!x.starts_with("https://")||!c.rules.split_whitespace().any(|r|format!("{}/",&x[8..]).starts_with(&format!("{}/",r.trim_end_matches('/')))))||c.query.len()>500||((c.web||c.yandex)&&c.query.trim().is_empty())||!matches!(c.host.as_str(),"mail.master83.ru"|"imap.yandex.ru"|"imap.mail.ru")||c.mail&&(fp||(!has_mail&&pass.is_none())||!c.senders.contains('@'))||c.yandex&&(fk||(!has_key&&key.is_none())||c.folder.trim().is_empty()) {return Err(bad())}
 sqlx::query("UPDATE newsroom SET owner_id=$1,revision=revision+1,config=$2,mail_secret=CASE WHEN $3 THEN NULL ELSE coalesce($4,mail_secret) END, search_secret=CASE WHEN $5 THEN NULL ELSE coalesce($6,search_secret) END").bind(admin.user_id).bind(Json(c)).bind(fp).bind(pass).bind(fk).bind(key).execute(&mut *tx).await?;
 },
 _=>return Err(bad())
 }
    tx.commit().await?;
    Ok(Redirect::to("/admin/newsroom"))
}
