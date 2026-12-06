#!/usr/bin/env bash
set -euo pipefail

# Регулярный переносимый бэкап PostgreSQL 19 + storage в S3-совместимое хранилище
TIMESTAMP=$(date +"%Y%m%d_%H%M%S")
BACKUP_DIR="/tmp/miropencart_backups"
mkdir -p "$BACKUP_DIR"

DUMP_FILE="${BACKUP_DIR}/miropencart_${TIMESTAMP}.dump"

echo "[1/3] Создание бинарного дампа PostgreSQL 19..."
docker compose exec -T db pg_dump \
  -U "${POSTGRES_USER:-miropencart_app}" \
  -d "${POSTGRES_DB:-miropencart}" \
  -Fc --compress=zstd > "$DUMP_FILE"

echo "[2/3] Загрузка дампа в S3 (${S3_BUCKET:-miropencart-backups})..."
if command -v aws >/dev/null 2>&1 && [ -n "${S3_ENDPOINT:-}" ]; then
  aws --endpoint-url "$S3_ENDPOINT" s3 cp "$DUMP_FILE" "s3://${S3_BUCKET}/pg/${TIMESTAMP}.dump"
  aws --endpoint-url "$S3_ENDPOINT" s3 sync ./storage "s3://${S3_BUCKET}/storage/"
else
  echo "AWS CLI / S3_ENDPOINT не настроен — локальный дамп сохранён в: $DUMP_FILE"
fi

echo "[3/3] Готово."
