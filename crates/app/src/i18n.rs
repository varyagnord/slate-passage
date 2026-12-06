use axum::{
    extract::{Request, State},
    http::header,
    middleware::Next,
    response::Response,
};

use crate::state::AppState;

/// 12 поддерживаемых языков: СНГ + популярные западные
pub const SUPPORTED_LANGS: &[(&str, &str)] = &[
    ("ru", "Русский"),
    ("en", "English"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("fr", "Français"),
    ("uk", "Українська"),
    ("kk", "Қазақша"),
    ("be", "Беларуская"),
    ("uz", "Oʻzbekcha"),
    ("az", "Azərbaycan"),
    ("hy", "Հայերեն"),
    ("ka", "ქართული"),
];

#[derive(Clone, Debug)]
pub struct ActiveLang(pub String);

pub fn is_supported(code: &str) -> bool {
    SUPPORTED_LANGS.iter().any(|(c, _)| *c == code)
}

/// Автоопределение наиболее вероятного языка при первом визите по Accept-Language
pub fn detect_from_accept_language(header_value: &str) -> &'static str {
    let mut best: Option<(&'static str, f32)> = None;

    for part in header_value.split(',') {
        let mut segments = part.trim().split(';');
        let raw_tag = segments.next().unwrap_or("").trim().to_ascii_lowercase();
        let primary = raw_tag.split('-').next().unwrap_or("");
        let q = segments
            .find_map(|s| s.trim().strip_prefix("q=").and_then(|v| v.parse::<f32>().ok()))
            .unwrap_or(1.0);

        if let Some((code, _)) = SUPPORTED_LANGS.iter().find(|(c, _)| *c == primary) {
            if best.map(|(_, bq)| q > bq).unwrap_or(true) {
                best = Some((*code, q));
            }
        }
    }

    best.map(|(c, _)| c).unwrap_or("ru")
}

pub async fn detect_language_middleware(
    State(_state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    // 1. Проверяем cookie `lang`
    let cookie_lang = req
        .headers()
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookies| {
            cookies
                .split(';')
                .find_map(|c| c.trim().strip_prefix("lang="))
                .map(|v| v.to_ascii_lowercase())
        })
        .filter(|l| is_supported(l));

    // 2. Иначе определяем автоматически по Accept-Language
    let resolved = cookie_lang.unwrap_or_else(|| {
        let accept = req
            .headers()
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("ru");
        detect_from_accept_language(accept).to_string()
    });

    req.extensions_mut().insert(ActiveLang(resolved));
    next.run(req).await
}
