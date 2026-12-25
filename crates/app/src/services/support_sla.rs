//! Order Support Tickets with 48h SLA tracking & median author response time (v40).

use uuid::Uuid;

pub fn status_label(status: &str) -> &'static str {
    match status {
        "open" => "Открыт",
        "waiting_author" => "Ждёт автора",
        "waiting_customer" => "Ждёт покупателя",
        "escalated" => "Эскалация админу",
        "resolved" => "Решён",
        "closed" => "Закрыт",
        _ => "Открыт",
    }
}

pub fn category_label(cat: &str) -> &'static str {
    match cat {
        "install" => "Установка и настройка",
        "conflict" => "Конфликт модулей / темы",
        "license_domain" => "Смена домена лицензии",
        "refund" => "Запрос возврата",
        "question" => "Вопрос по работе",
        _ => "Вопрос по работе",
    }
}

pub fn format_response_time(minutes: Option<i32>) -> String {
    match minutes {
        None => "Нет данных".into(),
        Some(m) if m < 60 => format!("{m} мин"),
        Some(m) => {
            let h = m / 60;
            let rem = m % 60;
            if rem == 0 {
                format!("{h} ч")
            } else {
                format!("{h} ч {rem} мин")
            }
        }
    }
}

pub fn valid_category(raw: &str) -> &'static str {
    match raw.trim() {
        "install" => "install",
        "conflict" => "conflict",
        "license_domain" => "license_domain",
        "refund" => "refund",
        _ => "question",
    }
}

/// Automatically escalates tickets waiting on the author past their 48h SLA deadline.
pub async fn auto_escalate_overdue(db: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
    let rows = sqlx::query_scalar::<_, Uuid>(
        "UPDATE order_support_tickets
         SET status = 'escalated',
             priority = CASE WHEN priority = 'normal' THEN 'high' ELSE priority END,
             escalated_at = coalesce(escalated_at, now()),
             updated_at = now()
         WHERE status IN ('open', 'waiting_author')
           AND sla_due_at < now()
         RETURNING id",
    )
    .fetch_all(db)
    .await?;

    for tid in &rows {
        let _ = sqlx::query(
            "INSERT INTO order_support_messages (ticket_id, author_id, author_role, body, is_internal)
             VALUES ($1, NULL, 'system', 'Истёк срок ответа автора (48 часов). Тикет автоматически эскалирован службе поддержки площадки.', false)",
        )
        .bind(tid)
        .execute(db)
        .await;
    }
    Ok(rows.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::format_response_time;

    #[test]
    fn formats_author_response_time() {
        assert_eq!(format_response_time(None), "Нет данных");
        assert_eq!(format_response_time(Some(35)), "35 мин");
        assert_eq!(format_response_time(Some(120)), "2 ч");
        assert_eq!(format_response_time(Some(150)), "2 ч 30 мин");
    }
}
