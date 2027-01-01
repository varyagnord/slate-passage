use super::*;
use axum::extract::Query;
use miropencart_templates::{EditorialMailTemplate, LetterView, MailOptions};
use serde_json::Value;

#[derive(serde::Deserialize)]
pub struct Page {
    open: Option<Uuid>,
    before: Option<Uuid>,
}
async fn access(state: &AppState, id: Uuid) -> Result<(), AppError> {
    if !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM editorial_mailbox m JOIN users u ON u.id=$1 WHERE (m.owner_id IS NULL OR m.owner_id=u.id) AND u.role_code='superadmin' AND NOT u.is_anonymized)").bind(id).fetch_one(&state.db).await? {return Err(AppError::Forbidden)}
    Ok(())
}
pub async fn desk(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(admin): Extension<AdminSession>,
    Query(page): Query<Page>,
) -> Result<Response, AppError> {
    access(&state, admin.user_id).await?;
    let (revision,Json(c),password,report,checked):(i64,Json<MailOptions>,bool,String,String)=sqlx::query_as("SELECT revision,settings,secret IS NOT NULL,report,coalesce(to_char(checked_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),'') FROM editorial_mailbox").fetch_one(&state.db).await?;
    let data=sqlx::query_as::<_,(Uuid,String,String,String,Option<Vec<u8>>,String,String,String,bool,String)>("SELECT id,to_char(created_at AT TIME ZONE 'Europe/Moscow','DD.MM HH24:MI'),status,note||CASE art_state WHEN 'pending' THEN ' Готовим обложку.' WHEN 'failed' THEN ' Обложку не удалось обновить.' WHEN 'mail' THEN ' Обложка из письма.' WHEN 'ready' THEN ' Обложка создана и прикреплена.' ELSE '' END,encrypted,coalesce(draft_id::text,''),CASE WHEN max_error AND max_due IS NULL THEN 'Ошибка MAX' WHEN max_due IS NOT NULL THEN 'Отправляем в MAX' WHEN max_mid IS NOT NULL THEN 'Доставлено в MAX' ELSE '' END,
 coalesce((SELECT n.slug FROM site_news n WHERE n.id=l.released_news AND n.published_at<=now()),
 (SELECT b.slug FROM blog_posts b WHERE b.id=l.released_post AND b.is_published AND b.published_at<=now()),''),l.destination='blog',coalesce(l.released_post::text,'')
 FROM editorial_letters l WHERE owner_id=$1 AND ($2::uuid IS NULL OR id<$2) AND ($3::uuid IS NULL OR id=$3) ORDER BY id DESC LIMIT 11").bind(admin.user_id).bind(page.before).bind(page.open).fetch_all(&state.db).await?;
    let before = if data.len() > 10 {
        data[9].0.to_string()
    } else {
        String::new()
    };
    let rows = data
        .into_iter()
        .take(10)
        .map(|(id, date, status, note, encrypted, draft, max_status, published_slug, blog, post_id)| {
            let letter = encrypted
                .and_then(|b| newsroom_svc::inbox::preview(&b))
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or_default();
            let mut original = letter["body"].as_str().unwrap_or_default().to_owned();
            for f in letter["files"].as_array().into_iter().flatten() {
                original += &format!(
                    "\n\n{}\n{}",
                    f["name"].as_str().unwrap_or_default(),
                    f["text"].as_str().unwrap_or_default()
                )
            }
            let retry =
                letter["sender"].is_string() && matches!(status.as_str(), "waiting" | "failed");
            LetterView {
                max_status,
                focused: page.open == Some(id),
                id: id.to_string(),
                date,
                status: if !published_slug.is_empty() {"Опубликовано"} else {match status.as_str() {
                    "waiting" => "Ожидает решения",
                    "queued" => "В очереди",
                    "running" => "Готовим материал",
                    "done" => "Готово",
                    "source" => "В источниках",
                    _ => "Не обработано",
                }}
                .into(),
                note,
                subject: letter["subject"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Письмо")
                    .into(),
                sender: letter["sender"].as_str().unwrap_or_default().into(),
                original,
                draft,
                published_slug,
                post_id,
                blog,
                retry,
            }
        })
        .collect();
    let mut res = HtmlTemplate(EditorialMailTemplate {
        lang,
        revision,
        c,
        password,
        report,
        checked,
        rows,
        before,
        labels: [
            "Без префикса",
            "Статья",
            "Новость",
            "Обзор",
            "Инструкция",
            "Доработать",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    })
    .into_response();
    res.headers_mut().insert(
        "cache-control",
        HeaderValue::from_static("private, no-store"),
    );
    Ok(res)
}
#[derive(serde::Deserialize)]
pub struct Input {
    action: String,
    revision: i64,
    id: Option<Uuid>,
    password: Option<String>,
    host: Option<String>,
    senders: Option<String>,
    formats: Option<String>,
    interval: Option<i32>,
    days: Option<i32>,
    retention: Option<i32>,
    limit: Option<i32>,
    enabled: Option<String>,
    automatic: Option<String>,
    distribution: Option<String>,
    mail_dzen: Option<String>,
    blog_dzen: Option<String>,
    social_prompt: Option<String>,
    style_version: Option<u8>,
    sample_minutes: Option<u16>,
    tg_emoji: Option<String>, tg_bold: Option<String>, tg_italic: Option<String>,
    tg_highlight: Option<String>, tg_quotes: Option<String>, tg_points: Option<u8>,
    tg_marker: Option<String>, tg_link: Option<String>,
    max_emoji: Option<String>, max_bold: Option<String>, max_italic: Option<String>,
    max_highlight: Option<String>, max_quotes: Option<String>, max_points: Option<u8>,
    max_marker: Option<String>, max_link: Option<String>,
    social_timeout: Option<i32>,
    retry_days: Option<i32>,
    mail_tg: Option<String>,
    mail_max: Option<String>,
    mail_vk: Option<String>,
    blog_tg: Option<String>,
    blog_max: Option<String>,
    blog_vk: Option<String>,
    adapt: Option<String>,
    report: Option<String>,
    retry: Option<String>,
    publish_copy: Option<String>,
    copy_missing: Option<String>,
    web: Option<String>,
    idle: Option<String>,
    covers: Option<String>,
    max_cover: Option<String>,
    max_edit_minutes: Option<i32>,
    max_edit_steps: Option<i32>,
    max_publish: Option<String>,
    max_enabled: Option<String>,
    max_result: Option<String>,
    show_subject: Option<String>,
    notify: Option<String>,
    p0: Option<String>,
    p1: Option<String>,
    p2: Option<String>,
    p3: Option<String>,
    p4: Option<String>,
    p5: Option<String>,
}
pub async fn save(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Input>,
) -> Result<Response, AppError> {
    require_same_origin(&state, &headers)?;
    access(&state, admin.user_id).await?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let bad =
        || AppError::BadRequest("Проверьте адреса, форматы, инструкции и пароль почты.".into());
    let mut tx = state.db.begin().await?;
    let (old,has):(Json<MailOptions>,bool)=sqlx::query_as("SELECT settings,secret IS NOT NULL FROM editorial_mailbox WHERE revision=$1 AND (owner_id=$2 OR owner_id IS NULL) FOR UPDATE").bind(f.revision).bind(admin.user_id).fetch_optional(&mut *tx).await?.ok_or(AppError::EditConflict)?;
    match f.action.as_str(){
 "save"|"reset"=>{
 let mut c=old.0.clone();
 let mut secret=None;
 if f.action=="reset"{c.prompts=MailOptions::default().prompts}else{
 let minutes=f.max_edit_minutes.unwrap_or(old.max_edit_minutes);
 let steps=f.max_edit_steps.unwrap_or(old.max_edit_steps);
 if !(1..=60).contains(&minutes)||!matches!(steps,4|8|40){return Err(bad())}
 let publish_copy=f.publish_copy.is_some();
 let copy_missing=f.copy_missing.unwrap_or_else(||old.copy_missing.clone());
 if !matches!(copy_missing.as_str(),"generate"|"review"|"plain"){return Err(bad())}
 if publish_copy && (f.enabled.is_none() || f.automatic.is_none()) {
    return Err(AppError::BadRequest("Для автоматического выпуска включите приём и обработку писем или снимите флажок публикации без правок.".into()))
 }
 let distribution=if f.distribution.as_deref()==Some("1") {
     let mut d=miropencart_templates::DispatchOptions{
         sample_minutes:old.distribution.sample_minutes,
         telegram_style:old.distribution.telegram_style.clone(),
         max_style:old.distribution.max_style.clone(),
         mail_dzen:f.mail_dzen.ok_or_else(bad)?,blog_dzen:f.blog_dzen.ok_or_else(bad)?,
         timeout:f.social_timeout.ok_or_else(bad)?,prompt:f.social_prompt.unwrap_or_default().trim().into(),
         mail_tg:f.mail_tg.is_some(),
         mail_max:f.mail_max.is_some(),
         mail_vk:f.mail_vk.is_some(),
         blog_tg:f.blog_tg.is_some(),
         blog_max:f.blog_max.is_some(),
         blog_vk:f.blog_vk.is_some(),
         adapt:f.adapt.is_some(),
         report:f.report.is_some(),
         retry:f.retry.is_some(),retry_days:f.retry_days.unwrap_or(old.distribution.retry_days),
     };
     if f.style_version == Some(1) {
         d.sample_minutes=f.sample_minutes.filter(|n|(5..=180).contains(n))
             .ok_or_else(||AppError::BadRequest("Выберите от 5 до 180 минут для предпросмотра.".into()))?;
         let style = |emoji: bool, bold: bool, italic: bool, highlight: bool, quotes: bool,
             points: Option<u8>, marker: Option<String>, link: Option<String>| {
             let invalid = || AppError::BadRequest("Проверьте число тезисов, маркер и подпись ссылки.".into());
             let link=link.unwrap_or_default().trim().to_owned();
             let marker=marker.ok_or_else(invalid)?;
             let points=points.filter(|v| *v<=3).ok_or_else(invalid)?;
             if !matches!(marker.as_str(), "🔹" | "•" | "—" | "✓" | "1.")
                 || !(1..=48).contains(&link.chars().count())
                 || link.contains(['<','>','@','/']) || link.chars().any(char::is_control) { return Err(invalid()); }
             Ok(miropencart_templates::AnnouncementStyle{emoji,bold,italic,highlight,quotes,points,marker,link})
         };
         d.telegram_style=style(f.tg_emoji.is_some(), f.tg_bold.is_some(), f.tg_italic.is_some(),
             f.tg_highlight.is_some(),f.tg_quotes.is_some(), f.tg_points,f.tg_marker,f.tg_link)?;
         d.max_style=style(f.max_emoji.is_some(), f.max_bold.is_some(), f.max_italic.is_some(),
             f.max_highlight.is_some(),f.max_quotes.is_some(), f.max_points,f.max_marker,f.max_link)?;
     }
     if d.prompt.is_empty(){d.prompt=miropencart_templates::DispatchOptions::default().prompt}
     if !(1..=30).contains(&d.retry_days) || !(15..=180).contains(&d.timeout) || d.prompt.chars().count()>1500 ||
         [&d.blog_dzen,&d.mail_dzen].iter().any(|mode|!matches!(mode.as_str(),"off"|"draft"|"publish")){
         return Err(AppError::BadRequest("Проверьте режим Дзена, задание для анонсов и время ожидания ИИ.".into()))
     }
     d
 }else{old.distribution.clone()};
 c=MailOptions{distribution,publish_copy,copy_missing,max_edit_minutes:minutes,max_edit_steps:steps,max_cover:f.max_cover.is_some(),max_publish:f.max_publish.is_some(),max_enabled:f.max_enabled.is_some(),show_subject:f.show_subject.is_some(),max_result:f.max_result.is_some(),web:f.web.is_some(),enabled:f.enabled.is_some(),automatic:f.automatic.is_some(),idle:f.idle.is_some(),covers:f.covers.is_some(),notify:f.notify.is_some(),host:f.host.ok_or_else(bad)?,senders:f.senders.unwrap_or_default().split_whitespace().map(str::to_lowercase).collect::<Vec<_>>().join("\n"),formats:f.formats.unwrap_or_default().to_ascii_lowercase(),interval:f.interval.ok_or_else(bad)?,days:f.days.ok_or_else(bad)?,retention:f.retention.ok_or_else(bad)?,limit:f.limit.ok_or_else(bad)?,prompts:[f.p0,f.p1,f.p2,f.p3,f.p4,f.p5].into_iter().map(Option::unwrap_or_default).collect()};
 if let Some(p)=f.password.filter(|p|!p.is_empty()){if p.len()>256{return Err(bad())}secret=Some(ai_provider::seal(&p).map_err(|_|bad())?)}
 if !matches!(c.host.as_str(),"mail.master83.ru"|"imap.yandex.ru"|"imap.mail.ru")|| (c.host!=old.host&&secret.is_none())||c.enabled&&(!has&&secret.is_none()||c.senders.is_empty())||c.senders.len()>1500||c.senders.split_whitespace().any(|a|!a.is_ascii()||a.matches('@').count()!=1||a.starts_with('@')||!a.contains('.')||a.contains('*'))||c.formats.split_whitespace().any(|s|!matches!(s,"txt"|"md"|"pdf"|"docx"))||!(1..=60).contains(&c.interval)||!(1..=30).contains(&c.days)||!(1..=90).contains(&c.retention)||!(1..=100).contains(&c.limit)||c.prompts.iter().any(|p|p.trim().is_empty()||p.chars().count()>1500){return Err(bad())}
 }
 let activate=c.publish_copy && c.enabled && c.automatic;
 let restart=!old.publish_copy || old.host!=c.host || old.senders!=c.senders || !old.enabled || !old.automatic;
 sqlx::query("UPDATE editorial_mailbox SET owner_id=$1,settings=$2,secret=coalesce($3,secret),revision=revision+1,
 copy_since=CASE WHEN NOT $4 THEN NULL WHEN $5 OR copy_since IS NULL THEN clock_timestamp() ELSE copy_since END,
 poll_version=poll_version+1,next_poll=now(),report='Настройки сохранены',probe=false")
 .bind(admin.user_id).bind(Json(c)).bind(secret).bind(activate).bind(restart).execute(&mut *tx).await?;
 }
 "check"|"poll" if has && (old.enabled||f.action=="check")=>{
 sqlx::query("UPDATE editorial_mailbox SET next_poll=now(),probe=$1,poll_version=poll_version+1,report='Запрос принят. Обновите список через минуту.'").bind(f.action=="check").execute(&mut *tx).await?;
 }
 "max_retry" if old.enabled && old.max_enabled=>{
 sqlx::query("UPDATE editorial_letters SET max_due=now(),max_attempts=0,max_error=false WHERE id=$1 AND owner_id=$2 AND encrypted IS NOT NULL AND max_due IS NULL AND max_error").bind(f.id.ok_or_else(bad)?).bind(admin.user_id).execute(&mut *tx).await?;
 }
 "retry" if old.enabled=>{
 if sqlx::query("UPDATE editorial_letters SET status='queued',copy_revision=NULL,note='' WHERE id=$1 AND owner_id=$2 AND status IN ('failed','waiting') AND draft_id IS NULL AND encrypted IS NOT NULL").bind(f.id.ok_or_else(bad)?).bind(admin.user_id).execute(&mut *tx).await?.rows_affected()!=1{return Err(AppError::EditConflict)}
 }
 _=>return Err(bad())
 }
    tx.commit().await?;
    Ok(Redirect::to("/admin/newsroom/mail").into_response())
}
