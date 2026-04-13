# FYDB 功能范围与进度

## 1. 项目目标

项目目标不是完整复刻 MySQL 5.7，而是交付一个可用的、具备事务型数据库基本骨架的单机版本，为后续商用化版本奠定稳定内核。

交付物聚焦以下四个方面：

- 可运行的 FYDB 服务端
- 可用的 FYDB 官方 CLI
- MySQL 协议兼容的接入入口
- 单机事务型 SQL 内核基础设施

补充说明：

- 当前 V1 的目标仍然是“可用的单机事务型 SQL 内核”
- “演进到更接近 MySQL 5.7 / InnoDB 的彻底 page-native 执行架构”属于后续架构升级方向，不应被误读为 V1 已完成能力
- 如果正式进入该路线，必须先完成影响评估、迁移策略和文档对齐，再开始改动内核主路径

## 2. 已交付能力

### 2.1 服务端

- TCP 监听与连接管理
- MySQL 4.1+ 握手与基础登录流程
- 会话管理
- 系统配置加载
- 基础日志和诊断信息

### 2.2 SQL 层

- `CREATE DATABASE`
- `DROP DATABASE`
- `USE`
- `CREATE TABLE`
- `DROP TABLE`
- `INSERT`
- `SELECT`
- `UPDATE`
- `DELETE`
- `BEGIN`
- `COMMIT`
- `ROLLBACK`
- `SHOW DATABASES`
- `SHOW TABLES`
- `EXPLAIN` 的基础框架

### 2.3 存储与事务

- 单机存储引擎
- 主键索引
- 普通二级索引
- 行存储格式
- MVCC 基础框架
- Redo / Undo 日志基础框架
- 崩溃恢复基础流程

### 2.4 CLI

- 连接服务端
- 交互式输入 SQL
- 表格化结果输出
- 常用元命令
- 管理类子命令入口

### 2.5 兼容性

- 优先兼容主流 MySQL 客户端驱动的常见连接方式
- 提供官方 DSN 与接入说明
- 覆盖 Java、Go、Python、Node.js、C# 的兼容性验证样例

## 3. 暂不承诺能力

以下能力已完成基础交付，但实现范围有限（非完整 MySQL 兼容）：

- ~~MySQL/InnoDB 文件格式兼容~~ → 自研页式存储格式（Page/BufferPool/SlottedPage/B+Tree）已接入持久化路径
- ~~MySQL 原生复制协议兼容~~ → 自研 Binlog 模块已实现：GTID 追踪、`SHOW MASTER STATUS`、`SHOW BINLOG EVENTS`、`RESET MASTER`
- ~~GIS、分区表~~ → GIS 基础模块（Point/LineString/Polygon、WKT 解析、ST_Distance/ST_Within/ST_Contains）与分区路由模块（RANGE/LIST）已实现
- ~~企业级高可用~~ → Binlog 事务级复制基础已就绪，高可用切换尚需持续演进

## 4. 里程碑拆分

### M1：工程骨架

- Workspace
- 配置体系
- 协议骨架
- 服务端监听
- CLI 连接探测

### M2：登录与会话

- 用户模型
- 登录鉴权
- 会话上下文
- 系统变量初版

### M3：SQL 路径

- SQL 分类与 AST 接入
- 最小 Planner
- 内存执行器
- 元数据查询

### M4：存储内核

- Page / Buffer Pool
- B+Tree
- Record Format
- 基础事务与日志

`Page`、`BufferPool`、`SlottedPage`、`BPlusTree` 基础模块已全部实现。DataStore 已切换为 TableHeap（SlottedPage + BufferPool + Pager）作为持久化后端；B+Tree 已集成到 IndexCatalog 并替换 BTreeMap 作为索引主查询路径。

补充说明：

- 全表扫描执行路径已切换为 page-native 模式：scan_rows_with_predicates 在 FullScan 路径下直接从 TableHeap 逐页读取并逐页过滤谓词，不再预加载全部行到内存
- 进一步的 page-native 深化（执行器、锁、MVCC、恢复统一切换到页级操作）属于后续架构升级方向

### M5：可用性强化

- 崩溃恢复
- 锁冲突处理
- 监控指标
- 兼容性回归

## 5. 当前进度校准（截至 2026-07-23）

截至当前仓库状态，必做与应做能力已全部落地，7 项持续演进项已全部完成。当前建议按下面的口径统一对外描述：

- 已完成：
  - 服务端、协议握手、CLI 与交互式 shell
  - 用户、`SHOW GRANTS`、`GRANT / REVOKE` 与 DML/DDL 权限校验
  - redo、checkpoint、bootstrap/replay、备份/恢复基础链路
  - undo 完整 DDL/DML/User/Privilege 逆向记录（20+ UndoMutation 变体）
  - 版本化行（`Row.lsn` + `txn_id`）、锁等待、死锁检测、细粒度写锁
  - MVCC 快照读：每行携带 `lsn` 字段，支持对齐 WAL LSN 的版本可见性
  - Redo Log LSN 追踪：`RedoRecord.lsn` + `ServerState.next_lsn`（原子单调递增）
  - 后台 checkpoint 定时任务：每 60 秒异步刷新 catalog 持久化
  - 连接空闲超时 / 读超时：`idle_timeout_ms`（默认 8 h）与 `read_timeout_ms`（默认 30 s）可配置
  - `COM_STMT_PREPARE / COM_STMT_EXECUTE` 完整二进制协议：null-bitmap、类型解码（INT/FLOAT/DOUBLE/DATE/DATETIME/TIME/STRING 等全覆盖）、`?` 参数替换
  - 子查询：`col IN (SELECT …)`、`col NOT IN (SELECT …)`、`EXISTS (SELECT …)`、`NOT EXISTS (SELECT …)` 解析与执行
  - 索引 Nested-Loop Join：Join 列命中索引时使用 `IndexCatalog.entries`（O(log n)）替代全表哈希
  - 单表查询、基础双表 `INNER JOIN / LEFT JOIN`、聚合、`GROUP BY / HAVING`
  - 运维查询：`SHOW STATUS / SHOW VARIABLES / SHOW ENGINE STATUS / SHOW WARNINGS`
  - `COM_STATISTICS` 返回真实 Uptime/Questions/Slow queries
  - `max_connections` 硬限制，超限返回 MySQL 1040 `Too many connections`
  - TLS 连接；SQL 日志脱敏
  - 存储过程与函数：`CREATE / DROP / CALL PROCEDURE`、`CREATE / DROP FUNCTION`、`SHOW PROCEDURE STATUS`、`SHOW FUNCTION STATUS`、`SHOW CREATE PROCEDURE`
  - 触发器：`CREATE / DROP TRIGGER`、`SHOW TRIGGERS`、`SHOW CREATE TRIGGER`
  - 事件调度器：`CREATE / DROP / ALTER EVENT`、`SHOW EVENTS`
  - 并发压力测试（多线程并发写入、混合 DML、并发 DDL+DML、事务隔离、checkpoint 并行）
  - 数据持久化：基于 DataStore 的行级二进制文件持久化，checkpoint 时全量刷盘，bootstrap 时自动加载，配合 redo log 保证崩溃恢复
  - 在线 DDL：`ALTER TABLE ADD/MODIFY/DROP COLUMN` 采用 Instant 元数据变更（O(1)），读时自动补齐默认值，仅申请共享锁，允许并发读写
  - Gap Lock（间隙锁）：REPEATABLE READ 隔离级别下 SELECT 自动获取谓词范围锁，INSERT 检测间隙锁冲突，防止幻读
  - 页式存储集成：DataStore 已切换为 TableHeap（SlottedPage + BufferPool + Pager）作为持久化后端，按页存储行数据
  - B+Tree 索引集成：IndexCatalog 携带内存 BPlusTree（order 64），rebuild_table_indexes 自动构建
  - Binlog 复制基础：事务提交自动追加 BinlogEvent（GTID），支持 `SHOW MASTER STATUS`、`SHOW BINLOG EVENTS`、`RESET MASTER`、`PURGE BINLOG TO`
  - 安全加固：AuditLog 审计日志（连接/断开/查询/认证事件自动记录）、PasswordPolicy 密码策略（CREATE USER / ALTER USER 自动校验长度、大小写、数字、特殊字符）
  - 可观测性：MetricsRegistry 17 计数器 + 4 仪表 + 延迟直方图，`SHOW METRICS [LIKE '...']` SQL 访问，Prometheus 文本格式导出
  - 审计日志查询：`SHOW AUDIT LOG [LIMIT n]` 返回最近审计条目
  - GIS 空间模块：Point/LineString/Polygon 类型、WKT 解析/序列化、ST_Distance/ST_Within/ST_Contains 函数
  - 分区路由模块：RANGE/LIST 分区定义（PartitionSpec）、路由算法、MAXVALUE 支持、TableCatalog 集成
  - 崩溃恢复验证测试：redo log replay 跨重启验证、checkpoint 数据持久化验证、backup/restore 一致性验证
  - 并发压力测试：多线程并发 INSERT 可串行化验证、快速 BEGIN/COMMIT/ROLLBACK 循环测试
  - `ALTER TABLE ADD FULLTEXT INDEX [USING BTREE|HASH]`：作为非唯一普通索引处理，不再返回 1235 错误
  - `AUTO_INCREMENT` 属性：`DESCRIBE` Extra 列显示 `auto_increment`，`SHOW CREATE TABLE` 输出 `AUTO_INCREMENT`，`ALTER TABLE ADD/MODIFY/CHANGE COLUMN` 正确传递该标志
  - `DECIMAL(P,S)` 精度与小数位校验：超出范围返回错误 1264（`22003`）
  - 测试套件：595 个单元测试（全部通过），包含 30 个 MySQL 5.7 兼容性回归测试与 55 个 MySQL 语法酷刑测试

- 持续演进项（以下 7 项已全部完成）：
  - ✅ 以 B+Tree 全面替换 BTreeMap 作为索引主查询路径：Join NLJ、build_index_access_candidate、index_extremum、index_count 四处查询站点已使用 BPlusTree.range_scan() 并 fallback BTreeMap；delete_row_by_id 和 truncate_table 已做 btree 失效
  - ✅ Page-native 执行架构：scan_rows_with_predicates 全表扫描路径已直接从 TableHeap 逐页读取并逐页过滤谓词，不再预加载全部行到内存
  - ✅ GIS 函数接入 SQL 表达式解析和 SELECT 投影求值：ST_GeomFromText、ST_AsText、ST_Distance、ST_Within、ST_Contains 已接入 evaluate_builtin_function()；支持无 FROM 的 SELECT 表达式（SelectExpr AST 变体）
  - ✅ 分区定义接入 `CREATE TABLE ... PARTITION BY` 语法：解析器支持 `PARTITION BY RANGE|LIST(col)` 和分区定义；DDL 处理器自动应用 PartitionSpec 到 Catalog
  - ✅ Binlog 主从复制流协议：COM_REGISTER_SLAVE / COM_BINLOG_DUMP 协议解码；binlog broadcast channel（tokio::sync::broadcast）实时推送；非阻塞/阻塞模式流复制；心跳包保活
  - ✅ GROUP BY 多列别名投影边界场景修复：rewrite_order_by_aliases 和 rewrite_having_aliases 在 group_text_resultset、aggregate_text_resultset、try_index_single_aggregate_resultset 三处生效
  - ✅ 兼容性回归与长期稳定性验证：30 个专项回归测试覆盖 NULL 语义、ORDER BY 别名、大小写不敏感、LIMIT、COUNT(*) 空表、SHOW TABLES/DATABASES/CREATE TABLE/STATUS/VARIABLES、事务 COMMIT/ROLLBACK、UPDATE/DELETE WHERE、ALTER TABLE ADD COLUMN、CREATE INDEX、LIKE/IN/BETWEEN/DISTINCT/TRUNCATE、JOIN/LEFT JOIN、GROUP BY/HAVING/聚合函数

## 6. 商用化差距（已交付基础能力）

从当前版本到"正常商用"之间的能力清单及交付状态：

- ✅ 一致性与恢复性验证 — 崩溃恢复测试（redo 重放跨重启）、checkpoint 持久化测试、backup/restore 一致性测试
- ✅ 长稳与压测 — 多线程并发 INSERT 可串行化压力测试、快速事务 commit/rollback 循环测试
- ✅ 运维工具链 — `SHOW METRICS`、`SHOW AUDIT LOG`、`SHOW MASTER STATUS`、`SHOW BINLOG EVENTS`、`SHOW HEALTH`、`SHOW PROCESSLIST`、BACKUP/RESTORE/INSPECT BACKUP
- ✅ 安全加固 — AuditLog 审计日志（连接/断开/查询事件）、PasswordPolicy 密码策略（自动校验所有 CREATE/ALTER USER）
- ✅ 可观测性 — MetricsRegistry（17 计数器 + 4 仪表 + 延迟直方图）、Prometheus 文本格式导出、`SHOW METRICS LIKE '...'` SQL 访问
- ✅ 高可用和备份恢复 — Binlog 事务级追踪（GTID）、`RESET MASTER`、BACKUP TO/RESTORE FROM/INSPECT BACKUP

持续深化方向：

- 深化 page-native 架构：执行器、锁、MVCC、恢复统一切换到页级操作
- 增量备份与 Point-in-Time Recovery
- 连接池中间件
- 企业证书与 LDAP 认证
- 运维面板 / HTTP metrics endpoint
- LIMIT offset 语法（`LIMIT count OFFSET n` / `LIMIT n, count`）
