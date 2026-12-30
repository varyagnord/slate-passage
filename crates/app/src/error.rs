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
    #[error("{1}")]
    Classified(StatusCode,&'static str,&'static str),
    #[error("Статья уже изменилась в другой вкладке. Скопируйте свой текст, обновите редактор и проверьте новую версию.")]
    EditConflict,
    #[error("Ошибка БД: {0}")]
    Database(#[from] sqlx::Error),
    #[error("Ошибка шаблона: {0}")]
    Template(#[from] askama::Error),
    #[error("Внутренняя ошибка: {0}")]
    Internal(#[from] anyhow::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let cause=match &self{
            Self::Classified(_,_,cause)=>Some(*cause),Self::Database(sqlx::Error::PoolTimedOut)=>Some("db_timeout"),
            Self::Database(_)=>Some("database"),Self::Template(_)=>Some("template"),_=>None,
        };
        let (status, msg) = match &self {
            AppError::Classified(status,message,_) => (*status,(*message).into()),
            AppError::NotFound => (StatusCode::NOT_FOUND, self.to_string()),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, self.to_string()),
            AppError::Forbidden => (StatusCode::FORBIDDEN, self.to_string()),
            AppError::BadRequest(m) => (StatusCode::BAD_REQUEST, m.clone()),
            AppError::EditConflict => (StatusCode::CONFLICT, self.to_string()),
            AppError::Database(_) => {
                tracing::error!( "Database error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Временная ошибка базы данных".into(),
                )
            }
            AppError::Template(_) => {
                tracing::error!( "Template render error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Ошибка отрисовки страницы".into(),
                )
            }
            AppError::Internal(_) => {
                tracing::error!( "Internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Внутренняя ошибка сервера".into(),
                )
            }
        };

        let escaped = msg
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;");

        let mut response=(
            status,
            Html(format!(
                "<div class=\"mx-auto max-w-2xl rounded-xl border border-red-200 bg-red-50 p-4 text-red-950\" role=\"alert\"><h1 class=\"text-base font-bold\">Ошибка {}</h1><p class=\"mt-1 text-sm\">{}</p></div>",
                status.as_u16(),
                escaped
            )),
        )
            .into_response();
        if let Some(cause)=cause{response.extensions_mut().insert(crate::monitor::Cause(cause));}
        response
    }
}

/// Чистая обёртка для Askama 0.16+ (без устаревшего askama_axum)
pub struct HtmlTemplate<T>(pub T);

impl<T: askama::Template> HtmlTemplate<T> {
    pub fn render_with_values(self, values: &dyn askama::Values) -> Result<Html<String>, AppError> {
        let layout = crate::routes::presentation::CURRENT
            .try_with(Clone::clone)
            .unwrap_or_default();
        let page = crate::i18n::PAGE.try_with(Clone::clone).unwrap_or_default();
        struct Scoped<'a> {
            layout: &'a miropencart_templates::site::SiteLayout,
            page: &'a miropencart_templates::locale::Page,
            rest: &'a dyn askama::Values,
            owner: bool,
        }
        impl askama::Values for Scoped<'_> {
            fn get_value<'a>(&'a self, key: &str) -> Option<&'a dyn std::any::Any> {
                if key == "site_layout" {
                    Some(self.layout)
                } else if key == "page" {
                    Some(self.page)
                } else if key == "admin_owner" {
                    Some(&self.owner)
                } else {
                    self.rest.get_value(key)
                }
            }
        }
        let scoped = Scoped {
            layout: &layout,
            page: &page,
            rest: values,
            owner: crate::routes::auth::IS_OWNER.try_with(|owner| *owner).unwrap_or_default(),
        };
        Ok(Html(crate::asset_links::html(self.0.render_with_values(&scoped)?)))
    }
}

impl<T: askama::Template> IntoResponse for HtmlTemplate<T> {
    fn into_response(self) -> Response {
        match self.render_with_values(askama::NO_VALUES) {
            Ok(html) => html.into_response(),
            Err(err) => err.into_response(),
        }
    }
}
