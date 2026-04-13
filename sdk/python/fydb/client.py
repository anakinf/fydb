from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Callable, Iterable

import pymysql
from pymysql.cursors import DictCursor


def _quote_literal(value: str) -> str:
    return "'" + value.replace("\\", "\\\\").replace("'", "''") + "'"


@dataclass(slots=True)
class ConnectionOptions:
    host: str = "127.0.0.1"
    port: int = 3306
    user: str = "root"
    password: str | None = None
    database: str = "system"
    connect_timeout: int = 5
    autocommit: bool = True

    def resolved_password(self) -> str:
        return self.password if self.password is not None else self.user


class FydbClient:
    def __init__(self, connection: pymysql.connections.Connection) -> None:
        self._connection = connection

    @classmethod
    def connect(cls, options: ConnectionOptions) -> "FydbClient":
        connection = pymysql.connect(
            host=options.host,
            port=options.port,
            user=options.user,
            password=options.resolved_password(),
            database=options.database,
            connect_timeout=options.connect_timeout,
            autocommit=options.autocommit,
            cursorclass=DictCursor,
        )
        return cls(connection)

    def close(self) -> None:
        self._connection.close()

    def __enter__(self) -> "FydbClient":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def query(
        self, sql: str, params: Iterable[Any] | None = None
    ) -> list[dict[str, Any]]:
        with self._connection.cursor() as cursor:
            cursor.execute(sql, params)
            return list(cursor.fetchall())

    def execute(self, sql: str, params: Iterable[Any] | None = None) -> int:
        with self._connection.cursor() as cursor:
            cursor.execute(sql, params)
            return int(cursor.rowcount)

    def scalar(self, sql: str, params: Iterable[Any] | None = None) -> Any:
        rows = self.query(sql, params)
        if not rows:
            return None
        return next(iter(rows[0].values()))

    def begin(self) -> None:
        self.execute("BEGIN")

    def commit(self) -> None:
        self._connection.commit()

    def rollback(self) -> None:
        self._connection.rollback()

    def transaction(self, fn: Callable[["FydbClient"], Any]) -> Any:
        self.begin()
        try:
            result = fn(self)
            self.commit()
            return result
        except Exception:
            self.rollback()
            raise

    def show_status(self) -> list[dict[str, Any]]:
        return self.query("SHOW STATUS")

    def show_variables(self) -> list[dict[str, Any]]:
        return self.query("SHOW VARIABLES")

    def show_health(self) -> list[dict[str, Any]]:
        return self.query("SHOW HEALTH")

    def show_locks(self) -> list[dict[str, Any]]:
        return self.query("SHOW LOCKS")

    def show_transactions(self) -> list[dict[str, Any]]:
        return self.query("SHOW TRANSACTIONS")

    def show_processlist(self) -> list[dict[str, Any]]:
        return self.query("SHOW PROCESSLIST")

    def show_engines(self) -> list[dict[str, Any]]:
        return self.query("SHOW ENGINES")

    def show_table_status(self, database: str | None = None) -> list[dict[str, Any]]:
        if database is None:
            return self.query("SHOW TABLE STATUS")
        return self.query(f"SHOW TABLE STATUS FROM {database}")

    def show_grants(self, user: str | None = None) -> list[dict[str, Any]]:
        if user is None:
            return self.query("SHOW GRANTS")
        return self.query(f"SHOW GRANTS FOR {user}")

    def show_create_user(self, user: str) -> list[dict[str, Any]]:
        return self.query(f"SHOW CREATE USER {user}")

    def kill(self, connection_id: int) -> int:
        return self.execute(f"KILL CONNECTION {connection_id}")

    def checkpoint(self) -> int:
        return self.execute("CHECKPOINT")

    def check_table(self, table: str) -> int:
        return self.execute(f"CHECK TABLE {table}")

    def analyze_table(self, table: str) -> int:
        return self.execute(f"ANALYZE TABLE {table}")

    def optimize_table(self, table: str) -> int:
        return self.execute(f"OPTIMIZE TABLE {table}")

    def backup(self, path: str) -> int:
        return self.execute(f"BACKUP TO {_quote_literal(path)}")

    def inspect_backup(self, path: str) -> list[dict[str, Any]]:
        return self.query(f"SHOW BACKUP {_quote_literal(path)}")

    def restore(self, path: str) -> int:
        return self.execute(f"RESTORE FROM {_quote_literal(path)}")
