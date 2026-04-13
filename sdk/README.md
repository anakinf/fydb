# FYDB SDKs

当前仓库提供五套官方 SDK / 兼容样例：

- `sdk/python`: 基于 `PyMySQL`
- `sdk/nodejs`: 基于 `mysql2/promise`
- `sdk/go`: 基于 `database/sql` 和 `go-sql-driver/mysql`
- `sdk/java`: 基于 JDBC 和 `mysql-connector-j`
- `sdk/dotnet`: 基于 `MySqlConnector`

它们都复用 MySQL 协议驱动，不重复实现协议栈，统一补齐 FYDB 默认连接参数、事务包装和管理命令入口。
当前 Python / Node.js / Go 为第一版 SDK 包装；Java / .NET 提供 V1 兼容接入样例与最小客户端封装。五套样例都覆盖 FYDB 常用运维入口，包括 `checkpoint`、`backup/inspect_backup/restore`、`show_status/variables/health/locks/transactions/processlist`、`show_engines`、`show_table_status`、`check/analyze/optimize table`。

统一连接约定见 [sdk/spec/connection.md](/Users/fengshufang/Documents/工作/2026/fydb/sdk/spec/connection.md)。
