use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("Ресурс не найден")]
    NotFound,
    #[error("Требуется авторизация")]
    Unauthorized,
    #[error("Недостаточно прав")]
    Forbidden,
    #[error("Некорректные данные: {0}")]
    BadRequest(String),
    #[error("Ошибка БД: {0}")]
    Database(#[from] sqlx::Error),
    #[error("Ошибка шаблона: {0}")]
    Template(#[from] askama::Error),
    #[error("Внутренняя ошибка: {0}")]
    Internal(#[from] anyhow::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, msg) = match &self {
            AppError::NotFound => (StatusCode::NOT_FOUND, self.to_string()),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, self.to_string()),
            AppError::Forbidden => (StatusCode::FORBIDDEN, self.to_string()),
            AppError::BadRequest(m) => (StatusCode::BAD_REQUEST, m.clone()),
            AppError::Database(e) => {
                tracing::error!(error = ?e, "Database error");
                (StatusCode::INTERNAL_SERVER_ERROR, "Временная ошибка базы данных".into())
            }
            AppError::Template(e) => {
                tracing::error!(error = ?e, "Template render error");
                (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка отрисовки страницы".into())
            }
            AppError::Internal(e) => {
                tracing::error!(error = ?e, "Internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, "Внутренняя ошибка сервера".into())
            }
        };

        (status, Html(format!("<h1>{}</h1><p>{}</p>", status.as_u16(), msg))).into_response()
    }
}

/// Чистая обёртка для Askama 0.16+ (без устаревшего askama_axum)
pub struct HtmlTemplate<T>(pub T);

impl<T: askama::Template> IntoResponse for HtmlTemplate<T> {
    fn into_response(self) -> Response {
        match self.0.render() {
            Ok(html) => Html(html).into_response(),
            Err(err) => AppError::Template(err).into_response(),
        }
    }
}
