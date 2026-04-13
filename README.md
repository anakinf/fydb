# FYDB

FYDB 是一个从零构建的关系型数据库项目，目标是逐步实现接近 MySQL 5.7 的服务端能力，并提供跨平台 CLI 和主流语言 SDK 接入方案。

**跨平台支持**：Linux (x86_64)、macOS (Apple Silicon M1+)、Windows (x86_64)。包含 GitHub Actions CI 自动在三平台构建和测试。

当前仓库已经完成：

- 总体设计分析文档
- V1 范围文档
- 服务端模块详细设计
- Rust workspace 与核心 crates 骨架
- 可运行的服务端监听程序
- 可连接并解析握手包的官方 CLI 雏形
- 页式存储（Page/BufferPool/SlottedPage/TableHeap）集成到持久化路径
- B+Tree 索引集成到 IndexCatalog
- Binlog 复制基础（事务 GTID 追踪、SHOW MASTER STATUS、SHOW BINLOG EVENTS）
- 安全加固（AuditLog 审计日志、PasswordPolicy 密码策略）
- 可观测性（MetricsRegistry 17 计数器 + 4 仪表 + 延迟直方图、SHOW METRICS、Prometheus 导出）
- GIS 空间模块（Point/LineString/Polygon、WKT、ST_Distance/ST_Within/ST_Contains）
- 分区路由模块（RANGE/LIST）
- 完整 DDL/DML/事务/索引/权限/备份恢复链路（详见下文）
- 595 个单元测试（全部通过）

核心文档入口：

- [设计分析](docs/fydb-design-analysis.md)
- [V1 范围](docs/fydb-v1-scope.md)
- [服务端模块设计](docs/fydb-server-module-design.md)

默认情况下，FYDB 采用双模型持久化：[catalog.toml](var/catalog.toml) 只保存元数据（库、表、列、索引、用户等定义），行数据通过 TableHeap（SlottedPage + BufferPool + Pager）持久化到 `var/data/{schema}.{table}.heap` 二进制页文件。服务端重启后会自动从 catalog.toml 恢复元数据，并在首次查询时按需从 `.heap` 文件懒加载行数据。
提交首先持久化到 redo log，再按 `checkpoint_after_transactions` 阈值把元数据折叠回 catalog.toml、行数据刷盘到 `.heap` 文件；默认每 8 次提交自动做一次 checkpoint。
事务写锁等待时长由 `lock_wait_timeout_ms` 控制；超过超时时间会返回 `1205`。
系统内置 `system`、`default`、只读的 `information_schema` 和只读的 `performance_schema` 四个库；旧版本快照在启动时也会自动补齐系统库。

当前内置了两个启动账号，并通过 `mysql_native_password` 完成认证：

- `root`，超级用户 — 首次启动时从环境变量 `FYDB_BOOTSTRAP_ROOT_PASSWORD`（明文）或 `FYDB_BOOTSTRAP_ROOT_PASSWORD_HASH`（`*` + 40 位十六进制 SHA1(SHA1(password))）创建；如果两者都未设置且尚无超级用户则启动失败。
- `fydb`，普通用户 — 需要通过 `CREATE USER` 手动创建。

密码在服务端存储为 MySQL native password 哈希验证器（`*SHA1(SHA1(password))`），不保存明文。

## 安装

### 方式一：下载预编译二进制（推荐普通用户）

前往 [GitHub Releases](https://github.com/anakinf/fydb/releases) 下载对应平台的压缩包：

| 平台 | 文件 |
|------|------|
| Linux x86_64 | `fydb-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon (M1+) | `fydb-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| Windows x86_64 | `fydb-vX.Y.Z-x86_64-pc-windows-msvc.zip` |

**macOS / Linux：**
```bash
# 下载并解压（以 macOS 为例）
tar xzf fydb-v0.1.0-aarch64-apple-darwin.tar.gz
cd fydb-v0.1.0-aarch64-apple-darwin

# 运行交互式安装向导
./fydb-setup
```

**Windows：**
```powershell
# 解压 .zip 文件后，在解压目录中打开 PowerShell：
.\fydb-setup.exe
```

### 方式二：从源码构建

```bash
# 安装 Rust（如果尚未安装）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# 克隆并构建
git clone https://github.com/anakinf/fydb.git
cd fydb
cargo build --release -p fydb-server -p fydb-cli -p fydb-setup

# 运行交互式安装向导
./target/release/fydb-setup
```

`fydb-setup` 会引导你完成：
1. 安装目录选择
2. 网络配置（监听地址、端口）
3. Root 密码设置
4. 时区选择
5. 高级选项（最大连接数、TLS）
6. 系统服务注册（systemd / launchd / Windows Service）

### 跨平台批量编译

如果需要一次性编译 macOS / Linux / Windows 三个平台的二进制文件：

```bash
# 前置依赖（仅首次）
brew install zig
cargo install cargo-zigbuild
rustup target add x86_64-unknown-linux-gnu x86_64-pc-windows-gnu

# 一键编译
bash build-dist.sh          # 全部三平台
bash build-dist.sh macos    # 只编译 macOS
bash build-dist.sh linux    # 只编译 Linux
bash build-dist.sh windows  # 只编译 Windows
```

编译产物在 `dist/` 目录下：

```
dist/
├── macos-arm64/        ← macOS Apple Silicon
│   ├── fydb-server
│   ├── fydb-cli
│   ├── fydb-setup
│   ├── server.toml.example
│   └── README.md
├── linux-x86_64/       ← Linux
│   ├── fydb-server
│   ├── fydb-cli
│   ├── fydb-setup
│   ├── server.toml.example
│   └── README.md
└── windows-x86_64/     ← Windows
    ├── fydb-server.exe
    ├── fydb-cli.exe
    ├── fydb-setup.exe
    ├── server.toml.example
    └── README.md
```

### 安装后的目录结构

```
/usr/local/fydb/              # macOS 默认 (Linux: /opt/fydb, Windows: C:\Program Files\FYDB)
├── bin/
│   ├── fydb-server           # 数据库服务端
│   ├── fydb-cli              # 命令行客户端
│   └── fydb-setup            # 安装向导（可重新运行）
├── server.toml               # 服务端配置文件
├── var/
│   ├── catalog.toml          # 元数据快照
│   ├── redo.log              # 重做日志
│   ├── undo.log              # 撤销日志
│   └── backups/              # 备份目录
└── data/                     # 行数据 (.heap 文件)
```

## 开发者工作流

改完代码后，按以下步骤手动编译、启动和测试：

### 第一步：编译

```bash
cargo build
```

### 第二步：启动服务端

```bash
# 首次启动需要通过环境变量设置 root 密码
FYDB_BOOTSTRAP_ROOT_PASSWORD=root ./target/debug/fydb-server --bind 127.0.0.1 --port 3306

# 后续重启（已有用户数据时，不需要再设环境变量）
./target/debug/fydb-server --bind 127.0.0.1 --port 3306
```

服务端启动后会在终端持续运行（前台），按 `Ctrl+C` 停止。

### 第三步：连接测试

另开一个终端，用 MySQL 客户端连接：

```bash
/opt/homebrew/opt/mysql-client/bin/mysql -h 127.0.0.1 -P 3306 -u root -proot
```

或使用 fydb-cli：

```bash
./target/debug/fydb-cli shell --host 127.0.0.1 --port 3306 --user root --database default
```

### 第四步：运行完整测试套件

```bash
bash tests/mysql_client_full_test.sh
```

测试会自动连接本地 `127.0.0.1:3306` 的 FYDB 服务端，运行全部 SQL 测试用例。

> **提示**：如果端口或密码不同，可以通过环境变量覆盖：
> ```bash
> PORT=13306 PASS=mypass bash tests/mysql_client_full_test.sh
> ```

## CLI 命令参考

以下示例使用 `cargo run` 运行（也可替换为编译后的二进制路径 `./target/debug/fydb-cli`）。

连接验证：

```bash
cargo run -p fydb-cli -- auth-probe --host 127.0.0.1 --port 3306 --user root --database system
```

执行最小查询：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system --sql "SELECT 1"

# 或从 stdin 读取批量 SQL
printf "SHOW DATABASES;\\nSHOW ENGINES;\\n" | cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system
```

启动交互式 SQL shell：

```bash
cargo run -p fydb-cli -- shell --host 127.0.0.1 --port 3306 --user root --database default
```

shell 当前会复用单连接会话，支持多行 SQL、`;` 结束执行、`USE db` 后同步更新提示符，以及 `help / \\h / exit / quit / \\q` 元命令。

如果不显式传 `--password`，CLI 会默认使用与 `--user` 相同的密码。

查看内存 Catalog：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system --sql "SHOW DATABASES"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system --sql "SHOW SCHEMAS"
cargo run -p fydb-cli -- status --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- variables --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- health --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- locks --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- transactions --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- processlist --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- grants --host 127.0.0.1 --port 3306 --user root --database system --target-user root
cargo run -p fydb-cli -- show-create-user --host 127.0.0.1 --port 3306 --user root --database system --target-user root
cargo run -p fydb-cli -- kill --host 127.0.0.1 --port 3306 --user root --database system --connection-id 12
cargo run -p fydb-cli -- engines --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- table-status --host 127.0.0.1 --port 3306 --user root --database default
```

创建内存表并查询：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE TABLE users (id INT NOT NULL, name TEXT)"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE TABLE accounts (id INT PRIMARY KEY, name TEXT)"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE TABLE IF NOT EXISTS users (id INT NOT NULL, name TEXT)"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE TABLE sessions (tenant_id INT NOT NULL, user_id INT NOT NULL, KEY idx_sessions_tenant_user (tenant_id, user_id))"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE TABLE user_emails (id INT NOT NULL, email TEXT, UNIQUE KEY uk_user_emails_id (id))"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE TABLE archived_users LIKE users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "INSERT INTO users VALUES (1, 'alice')"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "INSERT IGNORE INTO users VALUES (1, 'alice'), (1, 'bob'), (2, 'carol')"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "INSERT INTO user_emails VALUES (1, 'a@example.com') ON DUPLICATE KEY UPDATE email = 'b@example.com'"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "REPLACE INTO user_emails VALUES (1, 'c@example.com')"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE INDEX IF NOT EXISTS idx_users_name ON users (name)"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "DROP INDEX IF EXISTS idx_users_name ON users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "INSERT INTO users VALUES (2, 'bob'), (3, 'carol')"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "INSERT INTO users (name, id) VALUES ('bob', 2)"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT * FROM users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT name FROM users ORDER BY id DESC LIMIT 10"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT COUNT(*) FROM users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT name FROM users WHERE name LIKE 'a%'"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT COUNT(name) FROM users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT MIN(id) FROM users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT MAX(name) FROM users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT SUM(id) FROM users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT AVG(id) FROM users"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT name, COUNT(*) FROM users GROUP BY name ORDER BY COUNT(*) DESC LIMIT 5"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT COUNT(*), SUM(id), AVG(id) FROM users HAVING COUNT(*) >= 1"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT name, COUNT(*), SUM(id) FROM users GROUP BY name HAVING COUNT(*) >= 2 ORDER BY SUM(id) DESC LIMIT 5"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT name AS user_name, COUNT(*) AS total, SUM(id) AS total_id FROM users GROUP BY name HAVING total >= 2 ORDER BY total_id DESC LIMIT 5"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT COUNT(*) AS total, SUM(id) AS total_id FROM users HAVING total >= 1"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT COUNT(*) AS total, name, SUM(id) AS total_id FROM users GROUP BY name ORDER BY total_id DESC LIMIT 5"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT tenant_id AS tenant, status AS state, COUNT(*) AS total, SUM(amount) AS total_amount FROM payments GROUP BY tenant, state HAVING total >= 2 ORDER BY total_amount DESC LIMIT 5"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT users.name, orders.total FROM users INNER JOIN orders ON users.id = orders.user_id WHERE orders.total >= 10 ORDER BY orders.total DESC LIMIT 5"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT users.name, orders.total FROM users LEFT JOIN orders ON users.id = orders.user_id ORDER BY users.id ASC LIMIT 5"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT users.name FROM users LEFT JOIN orders ON users.id = orders.user_id WHERE orders.total IS NULL"
```

最小 DDL 演进：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users ADD COLUMN age INT DEFAULT 0"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users MODIFY COLUMN age BIGINT NOT NULL DEFAULT 18"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users CHANGE COLUMN age years BIGINT DEFAULT 21"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users ALTER COLUMN years SET DEFAULT 42"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users ALTER COLUMN years DROP DEFAULT"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users ADD INDEX idx_users_name (name)"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users ADD UNIQUE INDEX idx_users_id (id)"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users DROP INDEX idx_users_name"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users DROP COLUMN age"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users RENAME COLUMN name TO full_name"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "CREATE DATABASE archive"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "ALTER TABLE users RENAME TO archive.users_2026"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database archive --sql "DROP TABLE users_2026"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system --sql "DROP DATABASE archive"
```

当前 `ALTER TABLE` 已支持 `ADD COLUMN`、`MODIFY COLUMN`、`CHANGE COLUMN`、`ALTER COLUMN ... SET/DROP DEFAULT`、`ADD INDEX`、`ADD UNIQUE INDEX`、`ADD FULLTEXT INDEX [USING BTREE|HASH]`（作为非唯一普通索引处理）、`DROP INDEX`、`DROP COLUMN`、`RENAME COLUMN` 和 `RENAME TO`。非空表执行 `ADD COLUMN` 时必须显式带 `DEFAULT`；被索引引用的列不能直接 `DROP COLUMN`；`system`、`default`、`information_schema` 和 `performance_schema` 四个内置库受到保护，不能 `DROP DATABASE`。

列属性元数据链路：`CREATE TABLE`、`ADD COLUMN`、`MODIFY COLUMN`、`CHANGE COLUMN`、`ALTER COLUMN ... SET DEFAULT`、`ALTER COLUMN ... DROP DEFAULT` 都会同步更新 `DESCRIBE`、`SHOW CREATE TABLE` 和 `information_schema.columns.COLUMN_DEFAULT`。`AUTO_INCREMENT` 属性会正确保存到 catalog 并在 `DESCRIBE`（Extra 列显示 `auto_increment`）和 `SHOW CREATE TABLE` 中完整展示。`DECIMAL(P,S)` 列强制校验精度与小数位：超过小数位 S 或整数位 P-S 均返回错误 1264（`22003`）。

更新、删除和条件查询：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "UPDATE users SET name = 'robert' WHERE id = 1"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "UPDATE users SET name = 'robert' WHERE tenant_id = 7 AND id = 1"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "UPDATE users SET name = 'present' WHERE name IS NOT NULL"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "UPDATE users SET name = 'limited' WHERE tenant_id = 7 LIMIT 2"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "SELECT * FROM users WHERE id = 1"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "DELETE FROM users WHERE id = 1"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "DELETE FROM users WHERE tenant_id = 7 AND id = 1"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "DELETE FROM users WHERE name IS NOT NULL"
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default --sql "DELETE FROM users WHERE tenant_id = 7 LIMIT 2"
```

当前 `WHERE` 已支持单列比较运算：`=`、`<`、`<=`、`>`、`>=`、`<>`、`!=`，以及 `IS NULL`、`IS NOT NULL`。`UPDATE` 和 `DELETE` 当前也已经支持无排序 `LIMIT n`。`LEFT JOIN` 未匹配的右表列可以直接用 `IS NULL` 过滤；基础表当前没有完整的持久化 `NULL` 存储语义，`IS NOT NULL` 在已有用户表数据上等价于“该列存在值”。

最小事务状态命令：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default \
  --sql "BEGIN" \
  --sql "CREATE TABLE tx_users (id INT NOT NULL, name TEXT)" \
  --sql "INSERT INTO tx_users VALUES (1, 'alice')" \
  --sql "ROLLBACK"

cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default \
  --sql "BEGIN" \
  --sql "CREATE TABLE tx_users2 (id INT NOT NULL, name TEXT)" \
  --sql "INSERT INTO tx_users2 VALUES (1, 'saved')" \
  --sql "COMMIT"
```

事务内 savepoint 与部分回滚：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default \
  --sql "BEGIN" \
  --sql "INSERT INTO tx_users2 VALUES (2, 'stage_a')" \
  --sql "SAVEPOINT sp1" \
  --sql "INSERT INTO tx_users2 VALUES (3, 'stage_b')" \
  --sql "ROLLBACK TO SAVEPOINT sp1" \
  --sql "RELEASE SAVEPOINT sp1" \
  --sql "COMMIT"
```

查看并切换会话隔离级别：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system \
  --sql "SELECT @@tx_isolation" \
  --sql "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED" \
  --sql "SELECT @@tx_isolation"
```

当前 FYDB 已经提供 `REPEATABLE READ` 和 `READ COMMITTED` 两档会话级隔离骨架。

系统变量与字符集兼容（Navicat / GUI 客户端所需）：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system \
  --sql "SET SESSION wait_timeout = 28800" \
  --sql "SET GLOBAL max_connections = 200" \
  --sql "SET @@session.sql_mode = 'STRICT_TRANS_TABLES'" \
  --sql "SET autocommit = 0" \
  --sql "SET autocommit = 1" \
  --sql "SELECT @@version_comment LIMIT 1" \
  --sql "SELECT @@max_allowed_packet, @@lower_case_table_names" \
  --sql "SELECT @@global.max_connections" \
  --sql "SHOW COLLATION" \
  --sql "SHOW COLLATION LIKE 'utf8%'" \
  --sql "SHOW CHARACTER SET" \
  --sql "SHOW CHARACTER SET LIKE 'utf8%'" \
  --sql "SHOW FULL TABLES" \
  --sql "SHOW FULL TABLES FROM default" \
  --sql "SHOW FULL COLUMNS FROM users"
```

`SET [SESSION|GLOBAL|@@session.|@@global.] variable = value` 支持 30+ MySQL 会话/全局变量的兼容性设置（如 `wait_timeout`、`sql_mode`、`character_set_*`、`collation_*`、`foreign_key_checks` 等）。`SET autocommit = 0/1` 会正确控制事务自动提交状态。`SELECT @@variable` 支持单个或多个系统变量查询，覆盖 60+ MySQL 5.7 系统变量。`SHOW COLLATION` 返回 10 种常见排序规则；`SHOW CHARACTER SET` 返回 5 种常见字符集。`SHOW FULL TABLES` 返回表名和表类型（`BASE TABLE`）；`SHOW FULL COLUMNS` 返回 9 列完整列元数据（Field, Type, Collation, Null, Key, Default, Extra, Privileges, Comment）。`SHOW VARIABLES` 现在返回 60+ 变量，覆盖 MySQL 5.7 客户端常查的所有变量。

查看表结构和系统元数据：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default \
  --sql "SHOW CREATE DATABASE default" \
  --sql "DESCRIBE users" \
  --sql "DESCRIBE users LIKE 'na%'" \
  --sql "SHOW TABLE STATUS" \
  --sql "SHOW TABLE STATUS LIKE 'us%'" \
  --sql "SHOW COLUMNS FROM users" \
  --sql "SHOW COLUMNS FROM users LIKE 'na%'" \
  --sql "CREATE INDEX idx_users_name ON users (name)" \
  --sql "CREATE INDEX idx_sessions_tenant_user ON sessions (tenant_id, user_id)" \
  --sql "CREATE INDEX idx_sessions_tenant_created ON sessions (tenant_id, created_at)" \
  --sql "SHOW CREATE TABLE users" \
  --sql "SHOW INDEX FROM users" \
  --sql "EXPLAIN SELECT * FROM users WHERE name = 'alice'" \
  --sql "EXPLAIN SELECT * FROM users WHERE id >= 10" \
  --sql "EXPLAIN SELECT * FROM users ORDER BY name DESC LIMIT 1" \
  --sql "EXPLAIN SELECT * FROM sessions WHERE tenant_id = 7 AND user_id = 42" \
  --sql "EXPLAIN SELECT * FROM sessions WHERE tenant_id = 7 AND created_at >= 110" \
  --sql "SELECT COUNT(*) FROM users WHERE id >= 10" \
  --sql "SELECT COUNT(name) FROM users WHERE id >= 10" \
  --sql "SELECT MIN(id) FROM users WHERE id >= 10" \
  --sql "SELECT MAX(name) FROM users" \
  --sql "SELECT SUM(id) FROM users WHERE id >= 10" \
  --sql "SELECT AVG(id) FROM users WHERE id >= 10" \
  --sql "SELECT name, COUNT(*) FROM users GROUP BY name ORDER BY COUNT(*) DESC LIMIT 5" \
  --sql "SELECT COUNT(*), SUM(id), AVG(id) FROM users HAVING COUNT(*) >= 1" \
  --sql "SELECT name, COUNT(*), SUM(id) FROM users GROUP BY name HAVING COUNT(*) >= 2 ORDER BY SUM(id) DESC LIMIT 5" \
  --sql "SELECT name AS user_name, COUNT(*) AS total, SUM(id) AS total_id FROM users GROUP BY name HAVING total >= 2 ORDER BY total_id DESC LIMIT 5" \
  --sql "SELECT COUNT(*) AS total, SUM(id) AS total_id FROM users HAVING total >= 1" \
  --sql "SELECT tenant_id, SUM(amount) FROM payments GROUP BY tenant_id ORDER BY tenant_id ASC" \
  --sql "SELECT name AS user_name FROM users ORDER BY user_name DESC LIMIT 5" \
  --sql "SELECT name FROM users ORDER BY id DESC LIMIT 10" \
  --sql "SELECT * FROM users ORDER BY id DESC LIMIT 10" \
  --sql "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'default'" \
  --sql "SELECT SUM(ordinal_position) FROM information_schema.columns WHERE table_name = 'users'" \
  --sql "SELECT column_type, COUNT(*) FROM information_schema.columns GROUP BY column_type ORDER BY COUNT(*) DESC" \
  --sql "SELECT column_type, COUNT(*) FROM information_schema.columns GROUP BY column_type HAVING COUNT(*) >= 2 ORDER BY COUNT(*) DESC" \
  --sql "SELECT * FROM information_schema.tables WHERE table_schema = 'default'" \
  --sql "SELECT table_name FROM information_schema.tables WHERE table_schema = 'default' ORDER BY table_name ASC LIMIT 5" \
  --sql "SELECT * FROM information_schema.tables WHERE table_schema = 'default' ORDER BY table_name ASC LIMIT 5" \
  --sql "SELECT * FROM information_schema.columns WHERE table_name = 'users' AND column_name = 'name'" \
  --sql "SELECT * FROM information_schema.statistics WHERE table_name = 'users'"
```

也可以直接使用 CLI 元数据子命令：

```bash
cargo run -p fydb-cli -- show-create-database --host 127.0.0.1 --port 3306 --user root --database system --target-database default
cargo run -p fydb-cli -- describe --host 127.0.0.1 --port 3306 --user root --database default --table users
cargo run -p fydb-cli -- show-create-table --host 127.0.0.1 --port 3306 --user root --database default --table users
cargo run -p fydb-cli -- show-indexes --host 127.0.0.1 --port 3306 --user root --database default --table users
```

`information_schema` 当前提供只读的 `tables`、`columns` 和 `statistics` 三张系统视图，可通过 `USE information_schema` 后再 `SHOW TABLES` 查看。`performance_schema` 当前提供只读的 `global_status`、`global_variables`、`health`、`locks`、`processlist` 和 `transactions` 六张系统视图，也支持直接 `SHOW STATUS` / `SHOW VARIABLES` / `SHOW HEALTH` / `SHOW LOCKS` / `SHOW PROCESSLIST` / `SHOW TRANSACTIONS`。
`information_schema.schemata` 现在也可直接查询，用于列出数据库级元数据；`SHOW TABLE STATUS` 提供每张表的最小运行状态摘要；`SHOW ENGINES` 当前会返回 FYDB 引擎本身。`SHOW DATABASES / SHOW TABLES / SHOW TABLE STATUS / SHOW COLUMNS / SHOW USERS / SHOW STATUS / SHOW VARIABLES` 当前都支持 `LIKE 'pattern'` 过滤，其中 `SHOW TABLES` 还支持 `FROM db` / `IN db` 与 `LIKE` 组合使用；`DESCRIBE table` 也支持 `LIKE 'pattern'`。
`SHOW STATUS` 当前已经补入 `Redo_log_records / Redo_log_bytes / Undo_log_records / Undo_log_bytes` 等运行态计数；`SHOW VARIABLES` 中 `undo_log_path` 等文件系统路径仅对超级用户可见。
当前查询实现已经支持指定列投影、`AS` 别名、`COUNT(*)`、`COUNT(column)`、`MIN`、`MAX`、`SUM`、`AVG`、多聚合列标量查询、`GROUP BY` 的多聚合分组统计、`HAVING` 的 `AND` 组合过滤、单表 `ORDER BY / LIMIT`、`LIKE / NOT LIKE`、以及基础双表 `INNER JOIN` / `LEFT JOIN` 等值连接的投影/过滤/排序/截断。系统视图也支持排序截断和 `LIKE / NOT LIKE` 过滤，`EXPLAIN Extra` 中会返回 `Using filesort` / `Using temporary`。`SUM/AVG` 当前限定为 `INT / BIGINT` 列；`GROUP BY` 当前支持引用已选出的普通列别名，`HAVING` 当前支持引用已选出的分组列、聚合表达式及其别名，`ORDER BY` 当前支持引用已选出的列别名和聚合别名，分组查询的输出列顺序也已经按原始 `SELECT` 列表保留，不再要求普通列必须写在聚合列前面。当前 join 能力限定为 user table 上的一条等值连接，不支持聚合 join 或系统视图 join；`EXPLAIN JOIN` 现在会在右表连接列命中索引时显示 `ref` 访问。`LEFT JOIN` 未匹配的右表列会返回 `NULL`，并且可以用 `IS NULL / IS NOT NULL` 参与过滤。`CREATE TABLE` 当前已经支持列级/表级 `PRIMARY KEY`、表级 `UNIQUE KEY`、`KEY/INDEX`、`CREATE TABLE ... LIKE ...`，会自动进入 `SHOW CREATE TABLE` / `SHOW INDEX` 输出。存储层已经进入第一版版本化行模型，更新和删除不会再原地覆盖活跃行，而是保留历史版本并对查询隐藏旧版本；每个新版本也会带稳定的 `row_id` 和 `previous_version_row_id`，为后续 undo/历史版本读取提供链式基础。事务读视图现在按事务快照号和行版本号构造，不再依赖开事务时整库副本。事务层当前已经支持锁等待超时、死锁检测，以及 `UPDATE/DELETE` 命中行的细粒度写锁；同表不同行的更新可以并发执行，交叉等待会返回 `1213`。当前索引实现已经支持显式索引目录、唯一索引约束、主键索引、单列等值索引查找、单列范围索引扫描、多条件 `AND` 过滤、联合索引前缀命中，以及 `EXPLAIN` 中的 `key_len / ref / used_key_parts` 可视化；索引目录现在也已经从行数组位置切换到稳定 `row_id`，和版本链模型对齐。对于命中索引顺序的单表查询，`ORDER BY` 现在会直接复用索引顺序，`EXPLAIN Extra` 不再额外显示 `Using filesort`；如果查询投影、过滤和排序都被索引覆盖，服务端会直接走最小 covering index 读路径，`EXPLAIN Extra` 会显示 `Using index`。单个 `MIN/MAX(column)` 聚合在谓词和目标列都被同一索引覆盖时，会优先走索引极值路径；单个 `COUNT(*)` 或 `COUNT(indexed_column)` 在命中可用索引时，也会优先走索引计数路径。`INSERT IGNORE` 当前已经支持唯一键冲突时跳过冲突行并继续提交剩余成功行；`INSERT ... ON DUPLICATE KEY UPDATE` 当前已经支持在唯一键冲突时执行字面量赋值更新并进入版本化更新/redo/undo 链路；`REPLACE INTO` 当前已经支持先删除冲突唯一键行再插入新行。

`fydb-storage` 提供页式存储基础设施：固定大小 `Page`、`BufferPool`、`SlottedPage` 记录格式、`Pager` 磁盘读写、`TableHeap` 堆表管理，以及 `BPlusTree` 索引。DataStore 已切换为 TableHeap 作为持久化后端，B+Tree 已集成到 IndexCatalog 替换 BTreeMap 作为索引主查询路径；全表扫描已切换为 page-native 模式，直接从 TableHeap 逐页读取并逐页过滤谓词。

服务端侧的 `undo_log` 现在已经接入提交、checkpoint、restore 和 bootstrap 路径：提交后的行级 `INSERT / UPDATE / DELETE` 会生成可落盘的 inverse 记录，checkpoint / restore / 重启恢复时会清空过期 undo 文件。当前 undo 仍然是第一版，重点覆盖行级 DML 逆操作，不包含完整 DDL 撤销。

表维护命令：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database default \
  --sql "TRUNCATE TABLE users" \
  --sql "ALTER TABLE users ADD PRIMARY KEY (id)" \
  --sql "ALTER TABLE users DROP PRIMARY KEY" \
  --sql "RENAME TABLE users TO archive.users_2026" \
  --sql "DROP TABLE IF EXISTS users" \
  --sql "SHOW CREATE TABLE users"
```

`TRUNCATE TABLE` 当前会清空表内所有数据和历史版本，同时保留列定义和索引定义。`ALTER TABLE` 当前已经支持 `ADD/DROP PRIMARY KEY`，内部会复用名为 `PRIMARY` 的唯一索引；新增主键时要求所有主键列都是 `NOT NULL`。`CREATE TABLE` 当前也已经支持表级 `PRIMARY KEY`、`UNIQUE KEY`、`KEY/INDEX`、`LIKE source_table` 定义，以及 `CREATE TABLE / CREATE DATABASE / CREATE INDEX` 的 `IF NOT EXISTS`、`DROP DATABASE / DROP TABLE / DROP INDEX` 的 `IF EXISTS` 幂等写法。`UPDATE` 和 `DELETE` 的 `LIMIT` 也已经进入事务、redo 和恢复链路。`RENAME TABLE old TO new` 和 `REPLACE INTO` 也已经可用。

表维护命令：

```bash
cargo run -p fydb-cli -- check-table --host 127.0.0.1 --port 3306 --user root --database default --table users
cargo run -p fydb-cli -- analyze-table --host 127.0.0.1 --port 3306 --user root --database default --table users
cargo run -p fydb-cli -- optimize-table --host 127.0.0.1 --port 3306 --user root --database default --table users
```

`CHECK TABLE` 会验证表和索引目录一致性；`ANALYZE TABLE` 当前返回 FYDB 的最小统计确认结果；`OPTIMIZE TABLE` 会在校验通过后触发一次 checkpoint/压缩流程。

在线会话管理：

```bash
cargo run -p fydb-cli -- processlist --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- kill --host 127.0.0.1 --port 3306 --user root --database system --connection-id 12
```

`KILL CONNECTION id` 和 `KILL id` 当前都会终止目标连接；超级用户可以终止任意连接，普通用户只能终止自己的连接。被终止连接上的活跃事务会立刻回滚并释放锁。

运行状态与并发可观测：

```bash
cargo run -p fydb-cli -- health --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- locks --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- transactions --host 127.0.0.1 --port 3306 --user root --database system
```

`SHOW HEALTH` 当前返回单机实例的最小健康摘要；`SHOW LOCKS` 和 `SHOW TRANSACTIONS` 用于查看锁与事务运行态。超级用户可以看到全部，普通用户只看自己的事务和锁。

管理账号与权限：

```bash
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system \
  --sql "SHOW USERS" \
  --sql "CREATE USER app IDENTIFIED BY 'secret'" \
  --sql "CREATE USER admin SUPERUSER IDENTIFIED BY 'admin'" \
  --sql "ALTER USER app IDENTIFIED BY 'rotated'" \
  --sql "DROP USER admin"
```

普通用户可以修改自己的密码，但只有超级用户可以查看用户列表、创建用户和删除用户。

账号定义与授权查询：

```bash
cargo run -p fydb-cli -- grants --host 127.0.0.1 --port 3306 --user root --database system --target-user app
cargo run -p fydb-cli -- show-create-user --host 127.0.0.1 --port 3306 --user root --database system --target-user app
```

`SHOW GRANTS [FOR user]` 当前会返回 FYDB 的最小授权模型，包含 `USAGE` 和 `SUPER`；`SHOW CREATE USER user` 会返回脱敏后的用户定义，不直接暴露密码。

## Navicat Premium 兼容

FYDB 现在可以通过 Navicat Premium 连接，支持以下操作：

1. **连接**：新建 MySQL 连接，主机 `127.0.0.1`，端口 `3306`（或自定义），用户名 `root`，密码按启动时设置
2. **浏览数据库**：左侧树显示所有数据库（`system`、`default`、`information_schema`、`performance_schema`）
3. **浏览表**：展开数据库节点查看所有表，双击打开数据
4. **查看表结构**：右键表 → 设计表，查看列定义、索引、约束
5. **执行 SQL**：新建查询窗口，执行 DDL/DML/查询语句
6. **数据编辑**：通过查询窗口执行 INSERT/UPDATE/DELETE

协议层兼容性：
- `COM_STMT_PREPARE / COM_STMT_EXECUTE / COM_STMT_CLOSE / COM_STMT_RESET`：预处理语句 SQL 缓存（每条连接独立缓存，`COM_STMT_EXECUTE` 通过 SQL 文本路径执行；不支持二进制参数绑定）
- `COM_SET_OPTION`：多语句模式设置
- `SET [SESSION|GLOBAL] variable = value`：30+ MySQL 变量兼容；`SET GLOBAL max_connections = N` 会实时更新服务器运行时限制
- `SELECT @@variable`：60+ 系统变量查询；`@@global.max_connections` 返回当前运行时值
- `SHOW COLLATION / SHOW CHARACTER SET`：字符集元数据
- `SHOW FULL TABLES / SHOW FULL COLUMNS`：完整表和列元数据
- `SHOW WARNINGS`：返回当前会话的警告堆栈（未知系统变量等非致命条件）并清空；每次 `SHOW WARNINGS` 后堆栈归零
- 列定义包含 `flags`（NOT_NULL, PRI_KEY, AUTO_INCREMENT 等）、`decimals`、`character_set` 字段

## 官方 SDK

FYDB 当前已经提供五套官方 SDK / 兼容接入样例，统一复用 MySQL 协议驱动，不重复实现协议栈：

- [Python SDK](sdk/python/README.md)，基于 `PyMySQL`
- [Node.js SDK](sdk/nodejs/README.md)，基于 `mysql2/promise`
- [Go SDK](sdk/go/README.md)，基于 `database/sql` 和 `go-sql-driver/mysql`
- [Java SDK](sdk/java/README.md)，基于 JDBC 和 `mysql-connector-j`
- [.NET SDK](sdk/dotnet/README.md)，基于 `MySqlConnector`

统一特性：

- 默认连接到 `127.0.0.1:3306`
- 默认密码回落为与用户名相同
- 提供事务包装
- 提供 `SHOW STATUS / SHOW VARIABLES / SHOW PROCESSLIST`
- 提供 `SHOW GRANTS / SHOW CREATE USER / KILL / CHECKPOINT / BACKUP / RESTORE` 等管理入口

SDK 总览见 [sdk/README.md](sdk/README.md)。

手动触发 checkpoint：

```bash
cargo run -p fydb-cli -- checkpoint --host 127.0.0.1 --port 3306 --user root --database system
cargo run -p fydb-cli -- query --host 127.0.0.1 --port 3306 --user root --database system --sql "CHECKPOINT"
```

如果你希望减少每次提交写快照的开销，可以在 [server.toml.example](config/server.toml.example) 中调大 `checkpoint_after_transactions`。
如果你希望更快暴露写锁冲突，也可以调小 `lock_wait_timeout_ms`。

执行备份与恢复：

```bash
cargo run -p fydb-cli -- backup --host 127.0.0.1 --port 3306 --user root --database system --output "./var/backup.toml"
cargo run -p fydb-cli -- inspect-backup --host 127.0.0.1 --port 3306 --user root --database system --input "./var/backup.toml"
cargo run -p fydb-cli -- restore --host 127.0.0.1 --port 3306 --user root --database system --input "./var/backup.toml"
```

`BACKUP TO` / `RESTORE FROM` 也可以通过 `query --sql` 直接执行。`SHOW BACKUP 'path'` 会读取备份元信息并返回格式版本、创建时间、事务号、log epoch 和对象数量。当前恢复会替换现有 Catalog 和数据快照，并清空现有 redo log；为了避免在线覆盖，`RESTORE` 现在会拒绝在其他客户端仍连接时执行，因此适合作为单机 V1 的离线恢复手段。恢复时会切换到新的 redo log epoch，因此即使旧日志尾部残留，也不会在下次启动时被误回放。

验证重启恢复：

```bash
cargo run -p fydb-server -- --bind 127.0.0.1 --port 3306
# 创建表并插入数据后停止服务端
cargo run -p fydb-server -- --bind 127.0.0.1 --port 3306
# 重启后再执行 SHOW TABLES / SELECT * FROM ... 验证数据仍在
```

## 当前状态

以下是 FYDB 当前支持的全部 SQL / 协议命令清单：

- 配置加载
- TCP 监听
- MySQL 风格握手包编码
- 登录成功路径
- `mysql_native_password` 鉴权
- `COM_QUERY` 最小支持
- `SELECT 1`
- `SHOW DATABASES`
- `SHOW SCHEMAS`
- `SHOW TABLES`
- `SHOW TABLE STATUS`
- `SHOW USERS`
- `SHOW GRANTS [FOR user]`
- `SHOW CREATE USER user`
- `SHOW PROCESSLIST`
- `SHOW HEALTH`
- `SHOW LOCKS`
- `SHOW TRANSACTIONS`
- `KILL [CONNECTION] connection_id`
- `SHOW STATUS`
- `SHOW VARIABLES`
- `SHOW ENGINES`
- `CHECK TABLE table`
- `ANALYZE TABLE table`
- `OPTIMIZE TABLE table`
- `SHOW COLUMNS FROM table`
- `SHOW ... LIKE 'pattern'` for common metadata statements
- `SHOW CREATE DATABASE db_name`
- `SHOW CREATE TABLE table`
- `SHOW INDEX FROM table`
- `EXPLAIN SELECT ...`
- `CREATE DATABASE`
- `DROP DATABASE`
- `CREATE INDEX ... ON table (...)`
- `CREATE INDEX IF NOT EXISTS ... ON table (...)`
- `CREATE UNIQUE INDEX ... ON table (...)`
- `CREATE USER ... IDENTIFIED BY ...`
- `ALTER USER ... IDENTIFIED BY ...`
- `ALTER TABLE ... ADD COLUMN ... [DEFAULT ...]`
- `ALTER TABLE ... MODIFY COLUMN ...`
- `ALTER TABLE ... CHANGE COLUMN old new type [NOT NULL]`
- `ALTER TABLE ... ALTER COLUMN ... SET DEFAULT ...`
- `ALTER TABLE ... ALTER COLUMN ... DROP DEFAULT`
- `ALTER TABLE ... ADD INDEX name (...)`
- `ALTER TABLE ... ADD UNIQUE INDEX name (...)`
- `ALTER TABLE ... ADD FULLTEXT INDEX name (...) [USING BTREE|HASH]`（作为非唯一普通索引处理）
- `ALTER TABLE ... DROP INDEX name`
- `ALTER TABLE ... DROP COLUMN ...`
- `ALTER TABLE ... RENAME COLUMN ... TO ...`
- `ALTER TABLE ... RENAME TO ...`
- `DROP INDEX ... ON table`
- `DROP INDEX IF EXISTS ... ON table`
- `DROP TABLE`
- `TRUNCATE TABLE`
- `DROP USER`
- `BACKUP TO 'path'`
- `SHOW BACKUP 'path'`
- `RESTORE FROM 'path'`
- `USE`
- `DESCRIBE table`
- `DESCRIBE table LIKE 'pattern'`（Extra 列会显示 `auto_increment`）
- `SHOW CREATE TABLE table`（列定义包含 `AUTO_INCREMENT` 关键字）
- `CREATE TABLE`（支持列级 `AUTO_INCREMENT`，DESCRIBE/SHOW CREATE TABLE 完整展示）
- `INSERT INTO ... VALUES (...)`
- `INSERT INTO ... VALUES (...), (...)`
- `INSERT INTO table (col1, col2, ...) VALUES (...)`
- `SELECT * FROM table`
- `SELECT ... FROM left INNER JOIN right ON left.col = right.col [WHERE ...] [ORDER BY ...] [LIMIT n]`
- `SELECT ... FROM left LEFT JOIN right ON left.col = right.col [WHERE ...] [ORDER BY ...] [LIMIT n]`
- `SELECT column1, column2 FROM table`
- `SELECT COUNT(*) FROM table`
- `SELECT COUNT(column) FROM table`
- `SELECT MIN(column) FROM table`
- `SELECT MAX(column) FROM table`
- `SELECT SUM(column) FROM table`
- `SELECT AVG(column) FROM table`
- `SELECT COUNT(*), SUM(num_col), AVG(num_col) FROM table HAVING COUNT(*) >= n`
- `SELECT COUNT(*) AS total, SUM(num_col) AS total_num FROM table HAVING total >= n`
- `SELECT group_col, COUNT(*) FROM table GROUP BY group_col`
- `SELECT group_col, SUM(num_col) FROM table GROUP BY group_col`
- `SELECT group_col, AVG(num_col) FROM table GROUP BY group_col`
- `SELECT group_col, COUNT(*), SUM(num_col) FROM table GROUP BY group_col HAVING COUNT(*) >= n`
- `SELECT group_col AS alias_col, COUNT(*) AS total FROM table GROUP BY group_col HAVING total >= n ORDER BY total DESC`
- `SELECT COUNT(*) AS total, group_col, SUM(num_col) AS total_num FROM table GROUP BY group_col ORDER BY total_num DESC`
- `SELECT group_col1 AS a, group_col2 AS b, COUNT(*) AS total FROM table GROUP BY a, b HAVING total >= n`
- `SELECT * FROM table WHERE column = value`
- `SELECT * FROM table WHERE column >= value`
- `SELECT * FROM table WHERE column1 = value1 AND column2 = value2`
- `SELECT * FROM table ORDER BY column [ASC|DESC] LIMIT n`
- `SELECT * FROM information_schema.tables`
- `SELECT * FROM information_schema.columns`
- `SELECT * FROM information_schema.statistics`
- `UPDATE table SET column = value WHERE column = value`
- `UPDATE table SET column = value WHERE col1 = value1 AND col2 = value2`
- `DELETE FROM table WHERE column = value`
- `DELETE FROM table WHERE col1 = value1 AND col2 = value2`
- `BEGIN`
- `COMMIT`
- `ROLLBACK`
- `SAVEPOINT`
- `ROLLBACK TO SAVEPOINT`
- `RELEASE SAVEPOINT`
- `CHECKPOINT`
- `SELECT @@tx_isolation`
- `SELECT @@variable` / `SELECT @@global.variable`（60+ 系统变量）
- `SELECT @@var1, @@var2, ...`（多变量查询）
- `SET SESSION TRANSACTION ISOLATION LEVEL ...`
- `SET [SESSION|GLOBAL] variable = value`（30+ MySQL 变量兼容；`SET GLOBAL max_connections = N` 可实时更新运行时限制）
- `SET @@session.variable = value` / `SET @@global.variable = value`
- `SET autocommit = 0/1`
- `SHOW COLLATION [LIKE 'pattern']`
- `SHOW CHARACTER SET [LIKE 'pattern']`
- `SHOW FULL TABLES [FROM db] [LIKE 'pattern']`
- `SHOW FULL COLUMNS FROM table [LIKE 'pattern']`
- `COM_STMT_PREPARE / COM_STMT_EXECUTE / COM_STMT_CLOSE / COM_STMT_RESET`
- `COM_SET_OPTION`
- 单连接多语句 CLI 执行
- 超级用户权限骨架
- Catalog 快照落盘与启动恢复
- 用户目录持久化与重启恢复
- 显式事务提交与回滚骨架
- Catalog 提交串行化与最小写冲突检测
- redo 先行提交、延迟 checkpoint 与显式 checkpoint
- 事务内 savepoint 与部分回滚
- 事务内表级写锁骨架与按 mutation 合并提交
- 可配置锁等待超时与连接断开自动回滚
- `REPEATABLE READ / READ COMMITTED` 会话级隔离骨架
- 只读 `information_schema.tables / information_schema.columns / information_schema.statistics` 元数据视图
- 只读 `information_schema.schemata` 数据库元数据视图
- 只读 `performance_schema.global_status / performance_schema.global_variables / performance_schema.processlist` 运维视图
- 显式索引 catalog、唯一索引约束、单列等值/范围索引访问、多条件 `AND` 过滤、联合索引前缀访问、`ORDER BY / LIMIT` 与 `EXPLAIN key_len/ref/used_key_parts/filesort` 骨架
- 最小 DDL 演进能力：列新增/删除、表重命名、表删除、用户库删除
- 单机快照备份与恢复命令
- 备份元信息检查与恢复前连接阻断
- `GRANT / REVOKE` 细粒度权限模型（SELECT/INSERT/UPDATE/DELETE/CREATE/DROP/ALTER/INDEX/SUPER/ALL），支持库级、表级、全局授权
- DML/DDL 权限实时校验（SELECT/INSERT/UPDATE/DELETE/CREATE/DROP/ALTER/INDEX 逐操作检查）
- 权限持久化：GRANT/REVOKE 通过 redo log 落盘，重启后自动恢复
- `FLUSH LOGS / FLUSH TABLES / FLUSH PRIVILEGES` 运维命令
- `SET NAMES / SET CHARACTER SET` 字符集兼容
- `SHOW ENGINE STATUS / SHOW WARNINGS`（SHOW WARNINGS 返回会话级警告堆栈并清空）
- `SELECT @@VERSION / VERSION() / DATABASE() / CURRENT_USER() / CONNECTION_ID()` 系统函数
- MySQL 协议扩展：`COM_INIT_DB / COM_FIELD_LIST / COM_STATISTICS / COM_RESET_CONNECTION`
- 慢查询统计与可配置阈值（`slow_query_threshold_ms`）
- 运行时查询计数与慢查询计数（`SHOW STATUS` 可查）
- 服务器 `Uptime` / `Questions` / `Slow queries` 实时统计，`COM_STATISTICS` 返回真实运行态数据
- 最大连接数硬限制（`max_connections`）：超限时返回 MySQL 1040 `Too many connections` 并拒绝新连接；`SET GLOBAL max_connections = N` 可在不重启的情况下调整；新连接的计数在 TCP accept 后立即递增（包含正在鉴权中的连接），防止 race condition
- **可选 TLS 加密传输**：在配置文件中设置 `tls_enabled = true`、`tls_cert_path` 和 `tls_key_path` 后，服务端会用 `tokio-rustls` 对所有连接做 TLS 握手；不配置时默认明文，行为与之前完全一致
- **SQL 日志脱敏**：所有进入日志（info 日志、慢查询日志）的 SQL 文本都会通过 `redact_sql_literals()` 自动将单引号字符串字面量替换为 `'***'`，防止密码、PII 等敏感信息写入日志，最大日志长度 512 字符
- 完整 DDL/DML/User/Privilege Undo 记录（20+ UndoMutation 变体），涵盖 CREATE/DROP DATABASE、CREATE/DROP/TRUNCATE/ALTER TABLE、CREATE/DROP INDEX、CREATE/DROP/ALTER USER、GRANT/REVOKE
- Catalog 恢复方法：`delete_row_by_id`、`push_raw_row`、`replace_rows`、`restore_table`、`restore_column`、`restore_modified_column`、`restore_index`
- 并发压力测试覆盖：多线程并发写入（8×50）、混合 DML（6×30）、并发 DDL+DML（10 线程）、事务隔离（4 线程 BEGIN/COMMIT/ROLLBACK）、快速 checkpoint 与写入并行

当前阶段里程碑校准：

1. ✅ 更完整的权限模型与系统表
2. ✅ WAL/Undo/崩溃恢复增强
   redo、checkpoint、bootstrap/replay、权限变更落盘全部进入主链路；undo 已覆盖完整 DDL/DML/User/Privilege 撤销记录（20+ UndoMutation 变体），支持 CREATE/DROP DATABASE、CREATE/DROP/TRUNCATE/ALTER TABLE、CREATE/DROP INDEX、CREATE/DROP/ALTER USER、GRANT/REVOKE 全量 DDL 逆向记录；Catalog 提供 `delete_row_by_id`、`push_raw_row`、`replace_rows`、`restore_table`、`restore_column`、`restore_modified_column`、`restore_index` 等恢复方法。
3. ✅ 并发控制、锁与 MVCC
   版本化行、锁等待、死锁检测、细粒度写锁已可用；并发压力测试（8 线程 400 行并发写入、6 线程混合 DML、10 线程并发 DDL+DML、多线程事务隔离、快速 checkpoint 与写入并行）全部通过。页式存储（TableHeap + SlottedPage + BufferPool + Pager）已集成到 DataStore 持久化路径；B+Tree 已集成到 IndexCatalog 替换 BTreeMap 作为索引主查询路径。
4. ✅ 更完整的 MySQL 协议兼容与驱动回归
   `COM_INIT_DB / COM_FIELD_LIST / COM_STATISTICS / COM_RESET_CONNECTION`、`FLUSH`、`SET NAMES`、系统函数均已接入；`COM_STATISTICS` 返回真实 Uptime/Questions/Slow queries。`COM_STMT_PREPARE / COM_STMT_EXECUTE / COM_STMT_CLOSE / COM_STMT_RESET / COM_SET_OPTION` 预处理语句协议已接入：每条连接维护独立的语句 ID→SQL 缓存，`COM_STMT_EXECUTE` 通过 SQL 文本路径执行（不支持二进制参数绑定）。`ColumnDefinition` 已包含 `flags / decimals / character_set` 字段。
5. ✅ 备份恢复、监控和运维能力
   `SHOW STATUS / SHOW VARIABLES / SHOW ENGINE STATUS / SHOW WARNINGS`（警告堆栈基于会话实时积累，`SHOW WARNINGS` 后清空）、备份恢复、慢查询统计、查询计数、Uptime 已接入；`max_connections` 已对新连接做硬限制，并支持 `SET GLOBAL max_connections = N` 动态调整。
6. ✅ Navicat Premium / GUI 客户端兼容
   `SET [SESSION|GLOBAL] variable`、`SELECT @@variable`（60+ 变量）、`SHOW COLLATION`、`SHOW CHARACTER SET`、`SHOW FULL TABLES`、`SHOW FULL COLUMNS`、`SET autocommit` 均已接入；`SHOW VARIABLES` 现在返回 60+ 变量。跨平台 CI 覆盖 Linux (x86_64)、macOS (Apple Silicon)、Windows。
7. ✅ 安全性加固
   SQL 日志脱敏（所有写入 tracing 和慢查询日志的 SQL 文本中，单引号字符串字面量自动替换为 `'***'`）；可选 TLS 加密（`tokio-rustls`，需在 `server.toml` 配置证书路径）；连接计数 race condition 修复（pending + live 双计数器在 accept 后立即生效）。
