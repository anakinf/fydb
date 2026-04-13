#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="${REPO_ROOT:-$(cd "$(dirname "$0")/../.." && pwd)}"
MYSQL_BIN="${MYSQL_BIN:-/opt/homebrew/opt/mysql-client/bin/mysql}"
MYSQLADMIN_BIN="${MYSQLADMIN_BIN:-/opt/homebrew/opt/mysql-client/bin/mysqladmin}"
HOST="${FYDB_HOST:-127.0.0.1}"
PORT="${FYDB_PORT:-3417}"
USER="${FYDB_USER:-root}"
PASS="${FYDB_PASSWORD:-root}"
DB="${FYDB_DATABASE:-testdb}"
OUT_DIR="${OUT_DIR:-/tmp/fydb_mysql57_restart_recovery}"

RUN_DIR="$OUT_DIR/run"
DATA_DIR="$RUN_DIR/data"
BACKUP_DIR="$RUN_DIR/backups"
LOG_DIR="$RUN_DIR/logs"
CONFIG_FILE="$RUN_DIR/server.toml"
SERVER_LOG="$LOG_DIR/fydb-server.log"

mkdir -p "$DATA_DIR" "$BACKUP_DIR" "$LOG_DIR"

(
  cd "$REPO_ROOT"
  cargo build -p fydb-server >/dev/null
)
SERVER_BIN="$REPO_ROOT/target/debug/fydb-server"

cat >"$CONFIG_FILE" <<EOF
bind_host = "${HOST}"
port = ${PORT}
catalog_snapshot_path = "${DATA_DIR}/catalog.toml"
redo_log_path = "${DATA_DIR}/redo.log"
undo_log_path = "${DATA_DIR}/undo.log"
backup_root_path = "${BACKUP_DIR}"
data_dir = "${DATA_DIR}"
checkpoint_after_transactions = 2
lock_wait_timeout_ms = 3000
EOF

mysql_cmd() {
  "$MYSQL_BIN" --protocol=TCP -h "$HOST" -P "$PORT" -u "$USER" -p"$PASS" \
    --ssl-mode=DISABLED --batch --raw --skip-column-names "$@"
}

start_server() {
  export FYDB_BOOTSTRAP_ROOT_PASSWORD="$PASS"
  (
    cd "$REPO_ROOT"
    exec "$SERVER_BIN" --config "$CONFIG_FILE" >"$SERVER_LOG" 2>&1
  ) &
  SERVER_PID=$!

  for _ in $(seq 1 60); do
    if "$MYSQLADMIN_BIN" --protocol=TCP -h"$HOST" -P"$PORT" -u"$USER" "-p${PASS}" ping >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  echo "server did not become ready; see $SERVER_LOG" >&2
  return 1
}

stop_server() {
  if [[ -n "${SERVER_PID:-}" ]] && kill -0 "$SERVER_PID" >/dev/null 2>&1; then
    kill "$SERVER_PID" >/dev/null 2>&1 || true
    wait "$SERVER_PID" >/dev/null 2>&1 || true
  fi
  SERVER_PID=""
  for _ in $(seq 1 30); do
    if ! "$MYSQLADMIN_BIN" --protocol=TCP -h"$HOST" -P"$PORT" -u"$USER" "-p${PASS}" ping >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
}

trap stop_server EXIT

start_server
mysql_cmd -e "CREATE DATABASE IF NOT EXISTS \`${DB}\`;"
mysql_cmd --database="$DB" -e "
  DROP TABLE IF EXISTS audit57_recovery;
  CREATE TABLE audit57_recovery (id INT PRIMARY KEY, note VARCHAR(40));
  INSERT INTO audit57_recovery VALUES (1, 'before-restart');
  CHECKPOINT;
  BEGIN;
  INSERT INTO audit57_recovery VALUES (2, 'rolled-back');
  ROLLBACK;
  INSERT INTO audit57_recovery VALUES (3, 'after-rollback');
  CHECKPOINT;
  SELECT id, note FROM audit57_recovery ORDER BY id;
" >"$OUT_DIR/pre_restart.log" 2>&1
stop_server

start_server
mysql_cmd --database="$DB" -e "
  SELECT id, note FROM audit57_recovery ORDER BY id;
  SHOW STATUS;
" >"$OUT_DIR/post_restart.log" 2>&1

echo "Wrote restart recovery evidence to $OUT_DIR"
