use axum::{
    Form,
    extract::{Extension, Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::{AdminCategoriesTemplate, CategoryEntry};
use serde::Deserialize;
use uuid::Uuid;

use super::auth::require_same_origin;
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    state::AppState,
};

pub async fn editor(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
) -> Result<impl IntoResponse, AppError> {
    let sections = sqlx::query_as::<_, (String, String, String, String, i32, bool, bool)>(
        "SELECT id::text AS id,slug,name_ru AS name,description,sort_order,published,show_in_menu
         FROM categories ORDER BY sort_order,name_ru,slug",
    )
    .fetch_all(&state.db)
    .await?;
    let sections = sections
        .into_iter()
        .map(
            |(id, slug, name, description, sort_order, published, show_in_menu)| CategoryEntry {
                id,
                slug,
                name,
                description,
                sort_order,
                published,
                show_in_menu,
            },
        )
        .collect();
    Ok(super::visitor::no_store(HtmlTemplate(
        AdminCategoriesTemplate { lang, sections },
    )))
}

#[derive(Deserialize)]
pub struct CategoryForm {
    slug: String,
    name: String,
    description: String,
    sort_order: i32,
    published: Option<String>,
    show_in_menu: Option<String>,
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<CategoryForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    save(&state, None, form).await
}

pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<CategoryForm>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    save(&state, Some(id), form).await
}

async fn save(
    state: &AppState,
    id: Option<Uuid>,
    form: CategoryForm,
) -> Result<Redirect, AppError> {
    let slug = form.slug.trim();
    let name = form.name.trim();
    let description = form.description.trim();
    if slug.len() > 80
        || slug.split('-').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
        || !(2..=65).contains(&name.chars().count())
        || description.chars().count() > 500
        || form.published.is_some() && description.is_empty()
    {
        return Err(AppError::BadRequest(
            "Укажите название, адрес из латинских букв и описание опубликованного раздела.".into(),
        ));
    }
    let published = form.published.is_some();
    let show_in_menu = form.show_in_menu.is_some();
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(31522828)")
        .execute(&mut *tx)
        .await?;
    let occupied: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM categories WHERE slug=$1 AND id IS DISTINCT FROM $2)
         OR EXISTS(SELECT 1 FROM category_slug_redirects WHERE slug=$1 AND category_id IS DISTINCT FROM $2)"
    ).bind(slug).bind(id).fetch_one(&mut *tx).await?;
    if occupied {
        return Err(AppError::BadRequest("Этот адрес раздела уже занят.".into()));
    }
    if let Some(id) = id {
        let old: String = sqlx::query_scalar("SELECT slug FROM categories WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
        if !published
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM modules WHERE category_id=$1)",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(AppError::BadRequest(
                "Сначала перенесите модули, для которых этот раздел основной.".into(),
            ));
        }
        sqlx::query("UPDATE categories SET slug=$2,name_ru=$3,description=$4,sort_order=$5,published=$6,show_in_menu=$7 WHERE id=$1")
            .bind(id).bind(slug).bind(name).bind(description).bind(form.sort_order).bind(published).bind(show_in_menu)
            .execute(&mut *tx).await?;
        if old != slug {
            sqlx::query("DELETE FROM category_slug_redirects WHERE slug=$1 AND category_id=$2")
                .bind(slug)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT INTO category_slug_redirects(slug,category_id) VALUES ($1,$2)")
                .bind(old)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
    } else {
        sqlx::query("INSERT INTO categories(slug,name_ru,description,sort_order,published,show_in_menu) VALUES ($1,$2,$3,$4,$5,$6)")
            .bind(slug).bind(name).bind(description).bind(form.sort_order).bind(published).bind(show_in_menu)
            .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    state.presentation.layout.invalidate();
    state.cache.bump_catalog();
    state.cache.bump_layout();
    Ok(Redirect::to("/admin/categories"))
}

pub const HAS_MODULES: &str = "EXISTS (
    SELECT 1 FROM modules m WHERE m.status='published' AND (
        m.category_id=c.id OR EXISTS(
           SELECT 1 FROM module_extra_categories a WHERE a.module_id=m.id AND a.category_id=c.id
        )
    )
)";

pub async fn navigation(state: &AppState) -> Result<Vec<(String, String)>, AppError> {
    let key = format!(
        "cat:nav:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.layout_epoch()
    );
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load::<Vec<(String, String)>, _, _>(
            key,
            |rows| (rows.len() * 96 + 64) as u32,
            move || async move {
                let rows = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    "SELECT c.slug,c.name_ru FROM categories c WHERE c.published AND c.show_in_menu AND {HAS_MODULES}
                     ORDER BY c.sort_order,c.name_ru,c.slug"
                )))
                .fetch_all(&db)
                .await?;
                Ok(rows)
            },
        )
        .await?;
    Ok((*cached).clone())
}

pub async fn navigation_menu(
    state: &AppState,
) -> Result<Vec<miropencart_templates::site::CatalogMenuEntry>, AppError> {
    let key = format!(
        "cat:mega:{}:{}",
        state.cache.catalog_epoch(),
        state.cache.layout_epoch()
    );
    let db = state.db.clone();
    let cached = state
        .cache
        .get_or_load::<Vec<miropencart_templates::site::CatalogMenuEntry>, _, _>(
            key,
            |rows| (rows.len() * 256 + 64) as u32,
            move || async move {
                let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
                    "SELECT c.slug,
                            c.name_ru,
                            c.description,
                            c.icon_key,
                            coalesce(cnt.n,0) AS published_count
                     FROM categories c LEFT JOIN (
                       SELECT category_id,count(*) AS n FROM (
                         SELECT id,category_id FROM modules WHERE status='published'
                         UNION ALL
                         SELECT m.id,a.category_id FROM module_extra_categories a
                         JOIN modules m ON m.id=a.module_id WHERE m.status='published' AND m.category_id<>a.category_id
                       ) visible GROUP BY category_id
                     ) cnt ON cnt.category_id=c.id
                     WHERE c.published AND c.show_in_menu AND (cnt.n>0 OR c.slug='themes')
                     ORDER BY c.sort_order, c.name_ru, c.slug",
                )
                .fetch_all(&db)
                .await?;
                Ok(rows
                    .into_iter()
                    .map(|(slug, title, description, icon_key, count)| {
                        miropencart_templates::site::CatalogMenuEntry {
                            slug,
                            title,
                            description,
                            icon_key,
                            count,
                        }
                    })
                    .collect())
            },
        )
        .await?;
    Ok((*cached).clone())
}
