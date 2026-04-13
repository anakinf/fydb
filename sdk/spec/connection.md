# FYDB Connection Spec

FYDB V1 优先复用 MySQL 协议驱动。各语言接入遵循同一组默认约定：

- Host: `127.0.0.1`
- Port: `3306`
- User: `root`
- Password: 启动时通过 `FYDB_BOOTSTRAP_ROOT_PASSWORD` 或 `FYDB_BOOTSTRAP_ROOT_PASSWORD_HASH` 环境变量设定
- Default database: `system`
- Auth plugin: `mysql_native_password`

> **Note**: FYDB 不再内置硬编码密码。首次启动前请设置 `FYDB_BOOTSTRAP_ROOT_PASSWORD=<明文>` 或 `FYDB_BOOTSTRAP_ROOT_PASSWORD_HASH=*<40 hex>`。下方示例中的 `password` 占位请替换为实际密码。

## DSN Examples

Python / PyMySQL:

```python
pymysql.connect(
    host="127.0.0.1",
    port=3306,
    user="root",
    password="root",
    database="system",
)
```

Node.js / mysql2:

```js
mysql.createConnection({
  host: "127.0.0.1",
  port: 3306,
  user: "root",
  password: "root",
  database: "system"
});
```

Go / go-sql-driver/mysql:

```go
root:root@tcp(127.0.0.1:3306)/system
```

Java / JDBC:

```text
jdbc:mysql://127.0.0.1:3306/system
```

.NET / MySqlConnector:

```text
Server=127.0.0.1;Port=3306;User ID=root;Password=root;Database=system;
```

## Session Notes

- `USE db_name` 会在同一连接内切换默认 schema。
- FYDB CLI `shell` 和 `query` 都会复用单连接会话。
- FYDB CLI `query` 在未传 `--sql` 时，会从 `stdin` 读取整段 SQL 脚本。
