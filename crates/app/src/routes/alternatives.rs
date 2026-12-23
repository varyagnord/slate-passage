use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use miropencart_templates::{
    locale::{path, translate},
    recovery::{Alternative, Editor},
};
use serde::Deserialize;
use uuid::Uuid;

pub(super) async fn matches(
    s: &AppState,
    id: Uuid,
    lang: &str,
    build: Option<&str>,
) -> Result<Vec<Alternative>, AppError> {
    let build_key = build.unwrap_or("*");
    let cache_key = format!(
        "alt:matches:{}:{}:{}:{lang}:{id}:{build_key}",
        s.cache.catalog_epoch(),
        s.cache.content_epoch(),
        s.cache.locale_epoch()
    );
    let db = s.db.clone();
    let docs_origin = s.config.docs_origin.as_str().trim_end_matches('/').to_owned();
    let lang_owned = lang.to_owned();
    let build_owned = build.map(str::to_owned);
    let cached = s
        .cache
        .get_or_load::<Vec<Alternative>, _, _>(
            cache_key,
            |items| (items.len() * 512 + 128) as u32,
            move || async move {
                #[derive(sqlx::FromRow)]
                struct Match {
                    slug: String,
                    title: String,
                    reason: String,
                    decision: String,
                    source_integration: String,
                    target_integration: String,
                    builds: Vec<String>,
                    php: Vec<String>,
                    old_quote: String,
                    new_quote: String,
                    old_summary: String,
                    new_summary: String,
                    source_slug: String,
                    old_doc: Option<String>,
                    new_doc: Option<String>,
                }
                let rows: Vec<Match> = sqlx::query_as(
                    "SELECT m.slug,coalesce(t.title,m.title) title,coalesce(r.explanation,'') reason,
                        coalesce(r.decision,'auto') decision,coalesce(sp.integration,'') source_integration,coalesce(mp.integration,'') target_integration,
                        ARRAY(SELECT unnest(src.compatible_builds) INTERSECT SELECT unnest(m.compatible_builds) ORDER BY 1) builds,
                        ARRAY(SELECT unnest(src.compatible_php) INTERSECT SELECT unnest(m.compatible_php) ORDER BY 1) php,
                        coalesce(a.old_quote,'') old_quote,coalesce(a.new_quote,'') new_quote,coalesce(st.summary,src.short_summary) old_summary,coalesce(t.summary,m.short_summary) new_summary,
                        src.slug source_slug,
                        (SELECT d.slug FROM module_docs_pages d WHERE d.module_id=src.id AND d.is_published AND a.old_quote<>'' AND position(a.old_quote IN d.title||' '||regexp_replace(d.content_html,'<[^>]*>',' ','g'))>0 ORDER BY sort_order,id LIMIT 1) old_doc,
                        (SELECT d.slug FROM module_docs_pages d WHERE d.module_id=m.id AND d.is_published AND a.new_quote<>'' AND position(a.new_quote IN d.title||' '||regexp_replace(d.content_html,'<[^>]*>',' ','g'))>0 ORDER BY sort_order,id LIMIT 1) new_doc
                        FROM modules src JOIN modules m ON m.id<>src.id AND m.compatible_builds && src.compatible_builds
                        JOIN archive_fact_revisions sr ON sr.module_id=src.id JOIN archive_fact_revisions mr ON mr.module_id=m.id
                        LEFT JOIN module_match_profiles sp ON sp.module_id=src.id LEFT JOIN module_match_profiles mp ON mp.module_id=m.id
                        LEFT JOIN module_alternatives r ON r.source_id=src.id AND r.target_id=m.id
                        LEFT JOIN archive_comparisons a ON a.source_id=src.id AND a.target_id=m.id AND sr.revision=a.src_revision AND mr.revision=a.dst_revision AND (SELECT enabled FROM archive_matching_config)
                        LEFT JOIN public_locale_ready t ON NOT t.on_docs AND t.path='/module/'||m.slug AND t.lang=$2
                        LEFT JOIN public_locale_ready st ON NOT st.on_docs AND st.path='/module/'||src.slug AND st.lang=$2
                        WHERE src.id=$1 AND m.status='published' AND NOT m.is_demo AND r.decision IS DISTINCT FROM 'exclude' AND
                        (r.decision IN ('successor','pin') OR a.verified)
                        AND ($3::text IS NULL OR ($3=ANY(m.compatible_builds) AND $3=ANY(src.compatible_builds)))
                        ORDER BY CASE r.decision WHEN 'successor' THEN 0 WHEN 'pin' THEN 1 ELSE 2 END,a.position,m.slug LIMIT 3",
                )
                .bind(id)
                .bind(&lang_owned)
                .bind(build_owned.as_deref())
                .fetch_all(&db)
                .await?;
                let link = |slug: &str, doc: Option<&str>| match doc {
                    Some(ch) => format!("{docs_origin}{}", path(&lang_owned, &format!("/{slug}/{ch}"))),
                    None => path(&lang_owned, &format!("/module/{slug}")),
                };
                Ok(rows
                    .into_iter()
                    .map(|r| {
                        let label = translate(
                            &lang_owned,
                            match r.decision.as_str() {
                                "successor" => "Преемник",
                                "pin" => "Закреплённый аналог",
                                _ => "Та же задача",
                            },
                        );
                        let reason = if !r.reason.is_empty() && lang_owned == "ru" {
                            format!("{label} · {}", r.reason)
                        } else {
                            label.into()
                        };
                        let mut common = r.builds.join(", ");
                        if !r.php.is_empty() {
                            common.push_str(&format!(" · PHP {}", r.php.join(", ")));
                        }
                        let difference = if r.source_integration == r.target_integration {
                            r.target_integration.clone()
                        } else if !r.source_integration.is_empty() && !r.target_integration.is_empty() {
                            format!("{} → {}", r.source_integration, r.target_integration)
                        } else {
                            String::new()
                        };
                        Alternative {
                            url: link(&r.slug, None),
                            name: r.title,
                            reason,
                            common,
                            difference,
                            source_url: link(
                                &r.source_slug,
                                r.old_doc.as_deref().filter(|_| lang_owned == "ru"),
                            ),
                            target_url: link(
                                &r.slug,
                                r.new_doc.as_deref().filter(|_| lang_owned == "ru"),
                            ),
                            old: if lang_owned == "ru" && !r.old_quote.is_empty() {
                                r.old_quote
                            } else {
                                r.old_summary
                            },
                            new: if lang_owned == "ru" && !r.new_quote.is_empty() {
                                r.new_quote
                            } else {
                                r.new_summary
                            },
                        }
                    })
                    .collect())
            },
        )
        .await?;
    Ok((*cached).clone())
}

pub async fn settings(State(s):State<AppState>,h:HeaderMap,Form(f):Form<AutoSettings>)->Result<Response,AppError>{
    require_same_origin(&s,&h)?;
    let mut tx=s.db.begin().await?;
    sqlx::query("UPDATE archive_matching_config SET enabled=$1,generation=generation+1").bind(f.enabled.is_some()).execute(&mut *tx).await?;
    sqlx::query("SELECT queue_archive_refresh()").execute(&mut *tx).await?;
    tx.commit().await?;
    s.cache.bump_catalog();
    Ok(Redirect::to("/admin/alternatives").into_response())
}
#[derive(Deserialize)]
pub struct AutoSettings{enabled:Option<String>}

pub async fn index(State(s): State<AppState>) -> Result<Response, AppError> {
    let (modules, automatic, pending) = tokio::try_join!(
        sqlx::query_as::<_, (String, String)>(
            "SELECT id::text,title FROM modules WHERE NOT is_demo ORDER BY title,id"
        )
        .fetch_all(&s.db),
        sqlx::query_scalar::<_, bool>("SELECT enabled FROM archive_matching_config")
            .fetch_one(&s.db),
        sqlx::query_as::<_, (String, String, String, String, String)>(
            "SELECT src.id::text,m.id::text,src.title,m.title,coalesce(nullif(a.new_quote,''),m.short_summary)
             FROM archive_comparisons a
             JOIN archive_fact_revisions sr ON sr.module_id=a.source_id AND sr.revision=a.src_revision
             JOIN archive_fact_revisions mr ON mr.module_id=a.target_id AND mr.revision=a.dst_revision
             JOIN modules src ON src.id=a.source_id
             JOIN modules m ON m.id=a.target_id
             LEFT JOIN module_alternatives r ON r.source_id=src.id AND r.target_id=m.id
             WHERE (SELECT enabled FROM archive_matching_config)
               AND src.status='archived' AND src.public_archive AND m.status='published'
               AND NOT a.verified AND r.decision IS NULL
             ORDER BY src.title,a.position,m.title"
        )
        .fetch_all(&s.db),
    )?;
    Ok(HtmlTemplate(Editor {
        lang: "ru".into(),
        relations: vec![],
        admin: true,
        needs_review: false,
        automatic,
        pending,
        title: String::new(),
        action: String::new(),
        modules,
        task: String::new(),
        integration: String::new(),
        rules: vec![],
        proposal: String::new(),
        preview: vec![],
    })
    .into_response())
}

async fn owner(s: &AppState, h: &HeaderMap, admin: bool) -> Result<Option<Uuid>, AppError> {
    if admin {
        Ok(None)
    } else {
        Ok(Some(super::media::seller_id(s, h).await?))
    }
}
pub async fn editor(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    admin: Option<Extension<AdminSession>>,
    h: HeaderMap,
) -> Result<Response, AppError> {
    let admin = admin.is_some();
    let owner = owner(&s, &h, admin).await?;
    let (title,task,integration,proposal,needs_review):(String,String,String,String,bool)=sqlx::query_as(
        "SELECT m.title,coalesce(p.task,''),coalesce(p.integration,''),coalesce(next.title,''),m.status='archived' AND NOT m.public_archive
         FROM modules m LEFT JOIN module_match_profiles p ON p.module_id=m.id
         LEFT JOIN module_successor_suggestions sug ON sug.source_id=m.id LEFT JOIN modules next ON next.id=sug.target_id
         WHERE m.id=$1 AND NOT m.is_demo AND ($2::uuid IS NULL OR m.seller_id=$2)"
    ).bind(id).bind(owner).fetch_optional(&s.db).await?.ok_or(AppError::NotFound)?;
    let prefix = if admin { "/admin" } else { "/seller" };
    let modules_fut = async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT id::text,title FROM modules WHERE status='published' AND NOT is_demo AND id<>$1 ORDER BY title,id",
        )
        .bind(id)
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let rules_fut = async {
        if admin {
            sqlx::query_as::<_, (String, String, String)>(
                "SELECT m.title,r.decision,r.explanation FROM module_alternatives r JOIN modules m ON m.id=r.target_id WHERE r.source_id=$1 ORDER BY m.title",
            )
            .bind(id)
            .fetch_all(&s.db)
            .await
            .map_err(AppError::from)
        } else {
            Ok(vec![])
        }
    };
    let relations_fut = async {
        sqlx::query_as::<_, (String, String, String, String, bool)>(
            "SELECT m.id::text,m.title,r.kind,r.note,r.pending FROM (
                SELECT target,kind,note,true AS pending FROM module_relation_proposals WHERE source=$1
                UNION ALL SELECT to_module_id,relation_type,note,false FROM module_relations WHERE from_module_id=$1
            ) r JOIN modules m ON m.id=r.target ORDER BY r.pending DESC,m.title,r.kind",
        )
        .bind(id)
        .fetch_all(&s.db)
        .await
        .map_err(AppError::from)
    };
    let (modules, rules, preview, relations) =
        tokio::try_join!(modules_fut, rules_fut, matches(&s, id, &lang, None), relations_fut)?;
    Ok(HtmlTemplate(Editor {
        relations,
        lang,
        admin,
        needs_review,
        automatic: false,
        pending: vec![],
        title,
        action: format!("{prefix}/modules/{id}/alternatives"),
        modules,
        task,
        integration,
        rules,
        proposal,
        preview,
    })
    .into_response())
}

#[derive(Deserialize)]
pub struct Change {
    action: String,
    relation: Option<String>,
    target: Option<Uuid>,
    task: Option<String>,
    integration: Option<String>,
    explanation: Option<String>,
}
pub async fn save(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    admin: Option<Extension<AdminSession>>,
    h: HeaderMap,
    Form(f): Form<Change>,
) -> Result<Response, AppError> {
    require_same_origin(&s, &h)?;
    let admin = admin.is_some();
    let owner = owner(&s, &h, admin).await?;
    let mut tx = s.db.begin().await?;
    sqlx::query_scalar::<_,Uuid>("SELECT id FROM modules WHERE id=$1 AND NOT is_demo AND ($2::uuid IS NULL OR seller_id=$2) FOR UPDATE")
        .bind(id).bind(owner).fetch_optional(&mut *tx).await?.ok_or(AppError::NotFound)?;
    if f.action == "verify_archive" && admin {
        sqlx::query("UPDATE modules SET public_archive=true WHERE id=$1 AND status='archived' AND NOT is_demo")
            .bind(id).execute(&mut *tx).await?;
    } else if f.action == "profile" {
        let task = f.task.as_deref().unwrap_or("").trim().to_lowercase();
        let integration = f.integration.as_deref().unwrap_or("").trim();
        if task.is_empty() && integration.is_empty() {
            sqlx::query("DELETE FROM module_match_profiles WHERE module_id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        } else {
            if task.is_empty()
                || integration.is_empty()
                || task.chars().count() > 100
                || integration.chars().count() > 100
            {
                return Err(AppError::BadRequest(
                    "Заполните оба поля, до 100 символов каждое.".into(),
                ));
            }
            sqlx::query("INSERT INTO module_match_profiles(module_id,task,integration) VALUES ($1,$2,$3) ON CONFLICT(module_id) DO UPDATE SET task=excluded.task,integration=excluded.integration")
                .bind(id).bind(task).bind(integration).execute(&mut *tx).await?;
        }
    } else {
        let target = f
            .target
            .filter(|t| *t != id)
            .ok_or_else(|| AppError::BadRequest("Выберите другой модуль.".into()))?;
        if !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM modules WHERE id=$1 AND status='published' AND NOT is_demo)")
            .bind(target).fetch_one(&mut *tx).await?{return Err(AppError::NotFound);}
        match f.action.as_str() {
            action @ ("relation" | "dismiss_relation" | "remove_relation") => {
                let kind = f.relation.as_deref().filter(|v| matches!(*v, "requires"|"conflicts_with"|"recommended_with"))
                    .ok_or_else(|| AppError::BadRequest("Выберите тип связи.".into()))?;
                let note = f.explanation.as_deref().unwrap_or("").trim();
                if note.chars().count()>350 { return Err(AppError::BadRequest("Сократите пояснение до 350 символов.".into())); }
                if action != "relation" && !admin { return Err(AppError::Forbidden); }
                if !admin {
                    sqlx::query("INSERT INTO module_relation_proposals VALUES($1,$2,$3,$4) ON CONFLICT(source,target,kind) DO UPDATE SET note=excluded.note")
                        .bind(id).bind(target).bind(kind).bind(note).execute(&mut *tx).await?;
                } else {
                    if action == "relation" {
                        if kind == "requires" {
                            sqlx::query("SELECT pg_advisory_xact_lock(345760112)").execute(&mut *tx).await?;
                            if sqlx::query_scalar::<_,bool>("WITH RECURSIVE reachable(id, depth, path) AS (
                                SELECT $1::uuid, 0, ARRAY[$1::uuid]
                                UNION ALL
                                SELECT r.to_module_id, d.depth + 1, d.path || r.to_module_id
                                FROM reachable d
                                JOIN module_relations r ON r.from_module_id = d.id AND r.relation_type = 'requires'
                                WHERE d.depth < 32 AND NOT (r.to_module_id = ANY(d.path))
                            ) SELECT EXISTS(SELECT 1 FROM reachable WHERE id = $2)").bind(target).bind(id).fetch_one(&mut *tx).await? {
                                return Err(AppError::BadRequest("Эта зависимость замыкает круг.".into()));
                            }
                        }
                        sqlx::query("INSERT INTO module_relations(from_module_id,to_module_id,relation_type,note) VALUES($1,$2,$3,$4)
                            ON CONFLICT(from_module_id,to_module_id,relation_type) DO UPDATE SET note=excluded.note")
                            .bind(id).bind(target).bind(kind).bind(note).execute(&mut *tx).await?;
                    } else if action == "remove_relation" {
                        sqlx::query("DELETE FROM module_relations WHERE from_module_id=$1 AND to_module_id=$2 AND relation_type=$3")
                            .bind(id).bind(target).bind(kind).execute(&mut *tx).await?;
                    }
                    sqlx::query("DELETE FROM module_relation_proposals WHERE source=$1 AND target=$2 AND kind=$3")
                        .bind(id).bind(target).bind(kind).execute(&mut *tx).await?;
                }
            }
            "propose" => {
                sqlx::query("INSERT INTO module_successor_suggestions VALUES($1,$2) ON CONFLICT(source_id) DO UPDATE SET target_id=excluded.target_id").bind(id).bind(target).execute(&mut *tx).await?;
            }
            "reset" if admin => {
                sqlx::query("DELETE FROM module_alternatives WHERE source_id=$1 AND target_id=$2")
                    .bind(id)
                    .bind(target)
                    .execute(&mut *tx)
                    .await?;
            }
            decision @ ("pin" | "exclude" | "successor") if admin => {
                let reason = f.explanation.as_deref().unwrap_or("").trim();
                if reason.chars().count() > 350 {
                    return Err(AppError::BadRequest(
                        "Пояснение должно помещаться в 350 символов.".into(),
                    ));
                }
                if decision == "successor" {
                    sqlx::query("DELETE FROM module_alternatives WHERE source_id=$1 AND decision='successor'").bind(id).execute(&mut *tx).await?;
                    sqlx::query("DELETE FROM module_successor_suggestions WHERE source_id=$1 AND target_id=$2").bind(id).bind(target).execute(&mut *tx).await?;
                }
                sqlx::query("INSERT INTO module_alternatives VALUES($1,$2,$3,$4) ON CONFLICT(source_id,target_id) DO UPDATE SET decision=excluded.decision,explanation=excluded.explanation")
                    .bind(id).bind(target).bind(decision).bind(reason).execute(&mut *tx).await?;
            }
            _ => return Err(AppError::Forbidden),
        }
    }
    tx.commit().await?;
    s.cache.bump_catalog();
    let role = if admin { "admin" } else { "seller" };
    Ok(Redirect::to(&format!("/{role}/modules/{id}/alternatives")).into_response())
}
