#!/bin/bash
# Pipe into psql -X -v ON_ERROR_STOP=1 against a disposable migrated test DB.
set -eu
cd "$(dirname "$0")/../.."
sed '/^-- VIEWS/,$d' scripts/tests/npd-settlement.sql
sed 's/^CREATE VIEW /CREATE TEMP VIEW /' migrations/20261226000197_npd_settlement_events.sql
sed '1,/^-- VIEWS/d' scripts/tests/npd-settlement.sql
