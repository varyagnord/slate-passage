#!/usr/bin/env bash
set -euo pipefail

# Еженедельная проверка восстанавливаемости бэкапа PostgreSQL 19 во временную БД (v40).
# После проверки временная БД удаляется, результат фиксируется в ops_backup_restore_checks.

BACKUP_REF="${1:-}"
PG_USER="${POSTGRES_USER:-miropencart_app}"
MAIN_DB="${POSTGRES_DB:-miropencart}"
TEST_DB="miro_restore_check_$$"
START_MS=$(date +%s%3N)

if [ -z "$BACKUP_REF" ]; then
  BACKUP_REF=$(ls -1t /tmp/miropencart_backups/miropencart_*.dump 2>/dev/null | head -n1 || true)
fi

notify_tg() {
  local text="$1"
  if [ -n "${OPS_ALERT_TG_BOT_TOKEN:-}" ] && [ -n "${OPS_ALERT_TG_CHAT_ID:-}" ]; then
    curl -sS -X POST "https://api.telegram.org/bot${OPS_ALERT_TG_BOT_TOKEN}/sendMessage" \
      -d chat_id="${OPS_ALERT_TG_CHAT_ID}" \
      --data-urlencode "text=${text}" >/dev/null || true
  fi
}

cleanup() {
  docker compose exec -T db dropdb --if-exists -U "$PG_USER" "$TEST_DB" >/dev/null 2>&1 || true
}
trap cleanup EXIT

if [ -z "$BACKUP_REF" ] || [ ! -f "$BACKUP_REF" ]; then
  echo "ERROR: backup dump file not found" >&2
  notify_tg "⚠️ [Мир OpenCart] Проверка бэкапа НЕ выполнена: файл дампа не найден."
  exit 1
fi

docker compose exec -T db createdb -U "$PG_USER" "$TEST_DB"

if docker compose exec -T db pg_restore -U "$PG_USER" -d "$TEST_DB" --no-owner --no-privileges < "$BACKUP_REF"; then
  TABLES=$(docker compose exec -T db psql -U "$PG_USER" -d "$TEST_DB" -tAc \
    "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public';" | tr -d '[:space:]')
  ROWS=$(docker compose exec -T db psql -U "$PG_USER" -d "$TEST_DB" -tAc \
    "SELECT coalesce((SELECT count(*) FROM users), 0) + coalesce((SELECT count(*) FROM modules), 0) + coalesce((SELECT count(*) FROM orders), 0);" | tr -d '[:space:]')
  END_MS=$(date +%s%3N)
  DUR_MS=$((END_MS - START_MS))
  docker compose exec -T db psql -U "$PG_USER" -d "$MAIN_DB" -v ON_ERROR_STOP=1 \
    -v ref="$BACKUP_REF" -v dur="$DUR_MS" -v tbl="$TABLES" -v rows="$ROWS" \
    -c "INSERT INTO ops_backup_restore_checks (backup_ref, status, duration_ms, tables_verified, rows_sample) VALUES (:'ref', 'passed', :dur, :tbl, :rows);"
  echo "OK: backup restored ($TABLES tables, $ROWS sample rows, ${DUR_MS}ms)"
  notify_tg "✅ [Мир OpenCart] Бэкап проверен: ${TABLES} таблиц, восстановление заняло ${DUR_MS} мс."
else
  END_MS=$(date +%s%3N)
  DUR_MS=$((END_MS - START_MS))
  docker compose exec -T db psql -U "$PG_USER" -d "$MAIN_DB" \
    -v ref="$BACKUP_REF" -v dur="$DUR_MS" \
    -c "INSERT INTO ops_backup_restore_checks (backup_ref, status, duration_ms, error_detail) VALUES (:'ref', 'failed', :dur, 'pg_restore returned non-zero exit code');" || true
  echo "FAILED: pg_restore error" >&2
  notify_tg "🚨 [Мир OpenCart] СБОЙ тестового восстановления бэкапа: ${BACKUP_REF}"
  exit 1
fi
