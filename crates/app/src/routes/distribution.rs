//! Internal rollout tracker. Saving a milestone never provisions a channel or sends a message.
use super::{
    admin_access::OWNER,
    auth::{AdminSession, require_same_origin},
    visitor,
};
use crate::{
    error::{AppError, HtmlTemplate},
    i18n::ActiveLang,
    services::autopublish,
    state::AppState,
};
use axum::{
    Form,
    extract::{Extension, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect},
};
use miropencart_templates::autopublish::{DistributionPlan, PlanItem};
use serde::Deserialize;
use std::collections::HashMap;

const GROUPS: &[(&str, &str)] = &[
    ("all", "Все направления"),
    ("start", "Первые подключения"),
    ("notify", "Уведомления"),
    ("blogs", "Блоги и СМИ"),
    ("video", "Видео"),
    ("community", "Сообщества"),
    ("tools", "Редакция и аналитика"),
    ("check", "Требуют проверки"),
];
const PHASES: &[(&str, &str)] = &[
    ("planned", "В плане"),
    ("working", "В работе"),
    ("blocked", "Есть препятствие"),
    ("verified", "Проверено"),
];
const ITEMS: &[(&str, &str, &str, &str)] = &[
    (
        "vk",
        "start",
        "ВКонтакте",
        "Создать сообщество, проверить публикацию и разрешение на сообщения. Отдельно оценить VK Mini Apps.",
    ),
    (
        "max",
        "start",
        "MAX",
        "Разделить канал новостей и личного бота. Проверить привязку, ответ, отключение и мини-приложение.",
    ),
    (
        "ok",
        "start",
        "Одноклассники",
        "Проверить публикацию в группе и Bot API с разрешения подписчика.",
    ),
    (
        "dzen",
        "start",
        "Дзен",
        "Проверить непустую ленту, подтверждение в Студии и ссылку на опубликованную статью.",
    ),
    (
        "rss",
        "start",
        "RSS сайта",
        "Проверить XML, постоянные идентификаторы, ссылки и обновление после правки.",
    ),
    (
        "inbox",
        "notify",
        "Центр уведомлений",
        "Настроить события по ролям, согласия, тихие часы и резервный канал.",
    ),
    (
        "email",
        "notify",
        "Электронная почта",
        "Разделить служебные письма и дайджест. Проверить доставку и отписку.",
    ),
    (
        "push",
        "notify",
        "Web Push и PWA",
        "Привязать устройства и проверить отзыв подписки и переход в защищённый кабинет.",
    ),
    (
        "habr",
        "blogs",
        "Хабр",
        "Согласовать формат корпоративного блога и подготовить технический разбор с замерами.",
    ),
    (
        "vc",
        "blogs",
        "vc.ru",
        "Проверить условия коммерческого блога и подготовить кейс магазина.",
    ),
    (
        "tenchat",
        "blogs",
        "TenChat",
        "Подготовить деловой пост, уточнить доступ к официальной интеграции.",
    ),
    (
        "tb",
        "blogs",
        "Т-Бизнес секреты",
        "Предложить редакции инструкцию для предпринимателей.",
    ),
    (
        "rbc",
        "blogs",
        "РБК Компании",
        "Проверить профиль компании и условия размещения экспертного материала.",
    ),
    (
        "spark",
        "blogs",
        "Spark",
        "Рассказать о развитии проекта и проверить переходы.",
    ),
    (
        "workspace",
        "blogs",
        "Workspace",
        "Согласовать кейс с веб-студией и заказчиком.",
    ),
    (
        "retail",
        "blogs",
        "Retail.ru",
        "Уточнить стоимость и формат публикации для розницы.",
    ),
    (
        "pikabu",
        "blogs",
        "Пикабу",
        "Проверить правила сообщества и подготовить практическую историю.",
    ),
    (
        "vkv",
        "video",
        "VK Видео",
        "Проверить загрузку обзора, обложку, субтитры и ссылку на модуль.",
    ),
    (
        "clips",
        "video",
        "VK Клипы",
        "Подготовить вертикальную демонстрацию одной функции.",
    ),
    (
        "rutube",
        "video",
        "RUTUBE",
        "Проверить Студию, доступ к API и модерацию инструкции.",
    ),
    (
        "gitflic",
        "community",
        "GitFlic",
        "Выложить согласованный пример SDK с лицензией и инструкцией.",
    ),
    (
        "gitverse",
        "community",
        "GitVerse",
        "Проверить зеркало примеров, релизы и ссылки на документацию.",
    ),
    (
        "oc",
        "community",
        "OpenCart и ocStore",
        "Согласовать правила форумов, включая OpenCartForum, и подготовить полезные ответы.",
    ),
    (
        "partners",
        "community",
        "Профессиональные сообщества",
        "Составить список групп PHP, 1С, SEO, электронной торговли, веб-студий и банковских интеграторов.",
    ),
    (
        "calendar",
        "tools",
        "Редакционный календарь",
        "Связать релизы, статьи, форум и биржу с согласованием и очередью.",
    ),
    (
        "ai",
        "tools",
        "EasyTokens и Qwen",
        "Проверять факты по документации модуля и находить похожие публикации.",
    ),
    (
        "authors",
        "tools",
        "Кабинет автора",
        "Подготовить ссылки, QR-коды, баннеры и виджеты с атрибуцией.",
    ),
    (
        "metrics",
        "tools",
        "Аналитика",
        "Сопоставить UTM, регистрацию, продажи, повторные покупки и возвраты.",
    ),
    (
        "compliance",
        "tools",
        "Права и согласия",
        "Проверить правила площадок, персональные данные, согласия, ОРД и маркировку.",
    ),
    (
        "looky",
        "check",
        "LOOKY",
        "Проверить действующие правила и доступность для бренда.",
    ),
    (
        "yarus",
        "check",
        "ЯRUS и малые сети",
        "Проверить существование и аудиторию. Исключить неработающие сервисы.",
    ),
    (
        "tg",
        "check",
        "Telegram",
        "До юридической проверки не активировать рассылки и рекламу.",
    ),
    (
        "youtube",
        "check",
        "YouTube",
        "Оставить вне рекламной автоматизации до проверки ограничений.",
    ),
];

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Filter {
    group: String,
    result: String,
}

#[derive(Deserialize)]
pub struct Change {
    key: String,
    phase: String,
    revision: i64,
    group: String,
}

fn group(value: &str) -> Result<&str, AppError> {
    match value {
        "" => Ok("all"),
        v if GROUPS.iter().any(|g| g.0 == v) => Ok(v),
        _ => Err(AppError::BadRequest(
            "Выберите направление из списка.".into(),
        )),
    }
}

const CURRENT: &str = "SELECT k.item, last.phase, last.revision,
 to_char(last.changed_at AT TIME ZONE 'Europe/Moscow','DD.MM.YYYY HH24:MI')
 FROM unnest($1::text[]) k(item)
 CROSS JOIN LATERAL (SELECT phase,revision,changed_at FROM distribution_progress d
 WHERE d.item=k.item ORDER BY revision DESC LIMIT 1) last";

pub async fn index(
    State(state): State<AppState>,
    Extension(ActiveLang(lang)): Extension<ActiveLang>,
    Extension(actor): Extension<AdminSession>,
    Query(q): Query<Filter>,
) -> Result<impl IntoResponse, AppError> {
    let filter = group(&q.group)?;
    let ids: Vec<_> = ITEMS.iter().map(|i| i.0).collect();
    let progress = async {
        let rows = sqlx::query_as::<_, (String, String, i64, String)>(CURRENT)
            .bind(ids)
            .fetch_all(&state.db)
            .await?;
        let bot=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM author_notify_channels WHERE provider='max' AND enabled AND token_cipher IS NOT NULL)").fetch_one(&state.db).await?;
        Ok::<_, AppError>((rows, bot))
    };
    let (graph, (rows, max_bot)) =
        tokio::try_join!(autopublish::load_graph_cached(&state), progress)?;
    let feed = if graph.settings.dzen_feed_enabled {
        Some(
            autopublish::render_dzen_rss_cached(&state)
                .await?
                .items_count,
        )
    } else {
        None
    };
    let verified = rows.iter().filter(|r| r.1 == "verified").count();
    let mut by_key: HashMap<_, _> = rows
        .into_iter()
        .map(|(k, p, r, t)| (k, (p, r, t)))
        .collect();
    let items = ITEMS
        .iter()
        .filter(|i| filter == "all" || i.1 == filter)
        .map(|&(key, _, name, goal)| {
            let (phase, revision, updated) = by_key
                .remove(key)
                .unwrap_or_else(|| ("planned".into(), 0, String::new()));
            PlanItem {
                key,
                name,
                goal,
                phase,
                revision,
                updated,
            }
        })
        .collect();
    let public = |n: &autopublish::CachedChannelNode| n.provider != "dzen_rss";
    let channels = graph.channels.values().filter(|n| public(n)).count();
    let routes = graph
        .edges
        .iter()
        .filter(|e| e.auto_publish && graph.channels.get(&e.channel_id).is_some_and(public))
        .count();
    Ok(visitor::no_store(HtmlTemplate(DistributionPlan {
        lang,
        group: filter.to_owned(),
        groups: GROUPS,
        phases: PHASES,
        items,
        verified,
        total: ITEMS.len(),
        enabled: graph.settings.enabled,
        channels,
        routes,
        feed,
        max_bot,
        owner: actor.user_id == OWNER,
        notice: match q.result.as_str() {
            "saved" => "Этап сохранён.",
            "conflict" => "Этап уже изменён. Сверьте текущее значение.",
            _ => "",
        },
    })))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(actor): Extension<AdminSession>,
    headers: HeaderMap,
    Form(f): Form<Change>,
) -> Result<impl IntoResponse, AppError> {
    require_same_origin(&state, &headers)?;
    if actor.user_id != OWNER {
        return Err(AppError::Forbidden);
    }
    let filter = group(&f.group)?;
    if !(0..i64::MAX).contains(&f.revision)
        || !PHASES.iter().any(|p| p.0 == f.phase)
        || !ITEMS
            .iter()
            .any(|i| i.0 == f.key && (filter == "all" || filter == i.1))
    {
        return Err(AppError::BadRequest("Проверьте направление и этап.".into()));
    }
    let saved=sqlx::query("INSERT INTO distribution_progress(item,revision,phase,actor)
      SELECT $1,$2::bigint+1,$3,$4 WHERE $2 = coalesce((SELECT max(revision) FROM distribution_progress WHERE item=$1),0)
      ON CONFLICT(item,revision) DO NOTHING").bind(&f.key).bind(f.revision).bind(&f.phase).bind(actor.user_id)
      .execute(&state.db).await?.rows_affected()==1;
    let result = if saved { "saved" } else { "conflict" };
    Ok(visitor::no_store(Redirect::to(&format!(
        "/admin/autopublish/plan?group={filter}&result={result}#item-{}",
        f.key
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_has_unique_keys_and_known_groups() {
        let mut keys = std::collections::HashSet::new();
        for &(key, g, _, _) in ITEMS {
            assert!(
                keys.insert(key) && key.len() <= 48 && key.bytes().all(|b| b.is_ascii_lowercase())
            );
            assert_eq!(group(g).ok(), Some(g));
        }
        assert!(group("bad&result=saved").is_err());
    }
}
