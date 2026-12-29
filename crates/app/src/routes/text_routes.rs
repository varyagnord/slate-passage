use super::auth::{AdminSession, require_same_origin};
use crate::{
    error::AppError,
    services::{
        ai_provider,
        text_routes::{self, Profile, Routes, Vendor},
    },
    state::AppState,
};
use axum::{Extension, Form, extract::State, http::HeaderMap, response::Redirect};
use miropencart_templates::TextProfileView;
use serde::Deserialize;

pub fn profiles(config: &Routes) -> Vec<TextProfileView> {
    use Vendor::*;
    [
        (
            Cloud,
            "GigaChat · Cloud.ru",
            "GigaChat/GigaChat-4-37B-A3",
            vec![
                "GigaChat/GigaChat-4-37B-A3",
                "GigaChat/GigaChat-4-708B-A41",
                "ai-sage/GigaChat3.5-432B-A28B",
            ],
        ),
        (
            Giga,
            "GigaChat · Сбер",
            "GigaChat-2",
            vec!["GigaChat-2", "GigaChat-2-Pro", "GigaChat-2-Max"],
        ),
        (
            Alice,
            "Алиса · Yandex AI Studio",
            "aliceai-llm",
            vec!["aliceai-llm", "aliceai-llm-flash"],
        ),
    ]
    .into_iter()
    .map(|(vendor, title, default, options)| {
        let profile = config.profiles.get(&vendor);
        TextProfileView {
            id: vendor.id(),
            title,
            connected: profile.is_some(),
            active: config.translations == vendor || config.editorial == vendor,
            model: profile.map_or_else(|| default.into(), |p| p.model.clone()),
            param: profile.map(|p| p.param.clone()).unwrap_or_default(),
            options: profile.map_or_else(
                || options.into_iter().map(str::to_owned).collect(),
                |p| p.models.clone(),
            ),
        }
    })
    .collect()
}

#[derive(Deserialize)]
pub struct Change {
    revision: i64,
    action: String,
    vendor: Option<Vendor>,
    translations: Option<Vendor>,
    editorial: Option<Vendor>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    param: String,
    #[serde(default)]
    credential: String,
}

fn invalid() -> AppError {
    AppError::BadRequest("Проверьте выбранное подключение и модель.".into())
}

pub async fn save(
    State(state): State<AppState>,
    Extension(admin): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<Change>,
) -> Result<Redirect, AppError> {
    require_same_origin(&state, &headers)?;
    if !admin.fresh {
        return Err(AppError::Forbidden);
    }
    let (version, sqlx::types::Json(mut cfg)) = text_routes::read(&state.db).await?;
    if version != form.revision {
        return Err(AppError::EditConflict);
    }
    let notice = match form.action.as_str() {
        "switch" => {
            let translations = form.translations.ok_or_else(invalid)?;
            let editorial = form.editorial.ok_or_else(invalid)?;
            for v in [translations, editorial] {
                if v != Vendor::Easy && !cfg.profiles.contains_key(&v) {
                    return Err(invalid());
                }
            }
            cfg.translations = translations;
            cfg.editorial = editorial;
            "switched"
        }
        "remove" => {
            let v = form.vendor.ok_or_else(invalid)?;
            if cfg.translations == v || cfg.editorial == v || cfg.profiles.remove(&v).is_none() {
                return Err(invalid());
            }
            "removed"
        }
        "check" => {
            let vendor = form.vendor.ok_or_else(invalid)?;
            let model = form.model.trim();
            let param = form.param.trim();
            if !vendor.accepts(model, param) {
                return Err(invalid());
            }
            let raw = form.credential.trim();
            let ciphertext = if raw.is_empty() {
                cfg.profiles
                    .get(&vendor)
                    .ok_or_else(invalid)?
                    .ciphertext
                    .clone()
            } else {
                if raw.len() > 4096 || !raw.bytes().all(|c| c.is_ascii_graphic()) {
                    return Err(invalid());
                }
                ai_provider::seal(&format!("text-v1:{}:{raw}", vendor.id())).map_err(|_| {
                    AppError::BadRequest("На сервере не настроено шифрование ключей ИИ.".into())
                })?
            };
            let mut profile = Profile {
                model: model.into(),
                param: param.into(),
                models: vec![],
                ciphertext,
            };
            let external = profile.external(vendor).map_err(|_| invalid())?;
            let settings = ai_provider::settings(&state).await?;
            if !ai_provider::reserve(&state, &settings, Some(admin.user_id), 128).await? {
                return Err(AppError::BadRequest(
                    "Лимит ИИ исчерпан. Прежние настройки сохранены.".into(),
                ));
            }
            let client = external.client(&state).await.map_err(|_| {
                AppError::BadRequest("Проверьте корневой сертификат Минцифры на сервере.".into())
            })?;
            profile.models = match external.check(&client,settings.interactive_effort).await {
                Ok(list) => list,
                Err(_) => {
                    return Ok(Redirect::to(&format!(
                        "/admin/ai?connection=error-{}#profile-{}",
                        vendor.id(),
                        vendor.id()
                    )));
                }
            };
            cfg.profiles.insert(vendor, profile);
            "verified"
        }
        _ => return Err(invalid()),
    };
    let rows = sqlx::query(
        "UPDATE ai_text_routes SET config=$1,revision=revision+1 WHERE singleton AND revision=$2",
    )
    .bind(sqlx::types::Json(cfg))
    .bind(version)
    .execute(&state.db)
    .await?
    .rows_affected();
    if rows != 1 {
        return Err(AppError::EditConflict);
    }
    Ok(Redirect::to(&format!(
        "/admin/ai?connection={notice}#text-routing"
    )))
}
