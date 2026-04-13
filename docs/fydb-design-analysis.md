# FYDB 开发设计分析文档

## 1. 项目目标

FYDB 的目标是构建一个“能力和使用体验接近 MySQL 5.7”的数据库服务端，并提供：

- 兼容 MySQL 5.7 常用 SQL 能力与连接协议。
- 配套官方 CLI 工具，支持 macOS、Linux、Windows。
- 支持主流开发语言接入，优先复用现有 MySQL 驱动生态。
- 具备事务、索引、恢复、复制、权限、运维工具等数据库核心能力。

这类项目本质上不是普通业务系统，而是数据库内核工程。完整 1:1 复刻 MySQL 5.7 的全部行为、系统变量、边缘语义、存储格式和复制协议，成本极高，周期通常以“年”为单位。因此设计上必须坚持：

- 优先做“兼容产品”，不要一开始追求“完全复刻源码行为”。
- 优先做“协议兼容 + 常用能力兼容”，不要先做“文件格式兼容”。
- 优先复用 MySQL 生态驱动，SDK 做增强层，不做完全自定义协议。

## 2. 产品定位与边界

### 2.1 建议定位

建议将 FYDB 定位为：

- 一个面向 OLTP 场景的关系型数据库。
- 兼容 MySQL 5.7 常用 SQL 与客户端协议。
- 使用自研执行引擎和存储引擎。
- 在接入体验上尽量做到“像 MySQL”，但不承诺完全字节级兼容。

### 2.2 必须明确的“不兼容边界”

暂不承诺以下能力（部分已实现基础版本）：

- 不兼容 MySQL/InnoDB 的磁盘文件格式（采用自研页式存储：Page/BufferPool/SlottedPage/Pager/TableHeap）。
- 不兼容全部系统表、系统变量和管理命令。
- 不保证所有边缘 SQL 语义、优化器选择、报错码与 MySQL 5.7 完全一致。
- GIS 基础类型和空间函数已实现（Point/LineString/Polygon、ST_Distance/ST_Within/ST_Contains），已接入 SQL 表达式层（ST_GeomFromText/ST_AsText/ST_Distance/ST_Within/ST_Contains 可在 SELECT 中直接求值）。
- 分区表路由模块已实现（RANGE/LIST），已接入 `CREATE TABLE ... PARTITION BY RANGE|LIST(col)` DDL 语法。
- Binlog 复制基础已实现（事务 GTID 追踪、SHOW MASTER STATUS），远程 replica 流协议已实现基础能力（COM_REGISTER_SLAVE / COM_BINLOG_DUMP 协议解码、broadcast channel 实时推送、心跳保活）。

### 2.3 核心兼容策略

最关键的设计决策是：**优先兼容 MySQL 客户端连接协议与常用 SQL 方言。**

这样带来的收益非常大：

- Java、Go、Python、Node.js、PHP、C# 等语言可以直接使用已有 MySQL 驱动接入。
- 官方 SDK 可以从“底层驱动重造”降级为“增强型客户端封装”。
- CLI 也可以直接基于同一协议栈开发。
- 生态接入成本会比自定义协议低一个数量级。

## 3. 总体架构建议

### 3.1 技术路线建议

如果从零构建数据库内核，推荐：

- 服务端核心语言：Rust
- CLI 语言：Rust
- 官方 SDK：Go、Java、Python、Node.js、C#

推荐 Rust 的原因：

- 适合实现高并发网络、存储引擎、缓存、页管理、日志恢复等底层模块。
- 内存安全比 C/C++ 更适合长期维护数据库内核。
- 跨平台编译能力较好，便于同时支持 Linux、macOS、Windows。
- CLI 和服务端可以共享协议、序列化、错误码、配置解析等公共库。

如果更强调快速出原型，也可选择 Go 做第一阶段原型，但长期在存储引擎、页缓存、精细内存管理、并发控制上，Rust 更适合作为最终落地语言。

### 3.2 总体模块图

```mermaid
flowchart LR
    A["MySQL Compatible Protocol"] --> B["Connection / Session Manager"]
    B --> C["SQL Parser & Binder"]
    C --> D["Planner / Optimizer"]
    D --> E["Execution Engine"]
    E --> F["Transaction Manager"]
    E --> G["Catalog / Metadata"]
    E --> H["Storage Engine"]
    H --> I["Buffer Pool / Page Cache"]
    H --> J["Redo / Undo Log"]
    H --> K["Checkpoint / Recovery"]
    B --> L["Auth / ACL / TLS"]
    B --> M["Prepared Statements"]
    H --> N["Binlog / Replication"]
    B --> O["Metrics / Tracing / Admin"]
```

## 4. 服务端核心设计

### 4.1 网络与协议层

这一层决定 FYDB 是否能低成本获得生态支持，优先级最高。

建议支持：

- MySQL 握手协议。
- 用户认证与密码插件的基础兼容。
- 文本协议查询。
- 二进制协议与 Prepared Statement。
- 基础错误码、状态码、结果集元数据返回。
- TLS 连接。

设计建议：

- 将协议编解码独立成 `fydb-protocol` 模块。
- 会话状态、事务状态、变量管理独立成 `fydb-session` 模块。
- 尽早用真实 MySQL 驱动做兼容回归，而不是只写自测。

### 4.2 SQL 解析与语义分析

建议拆分为三层：

- Parser：把 SQL 文本解析为 AST。
- Binder：做库表列名解析、类型推导、函数匹配。
- Rewriter：做常量折叠、谓词下推、投影裁剪、子查询改写。

推荐做法：

- 初期以 MySQL 5.7 常用 DDL/DML 语法为目标，不一次性覆盖全部语法。
- 先支持 `CREATE/DROP DATABASE`、`CREATE/DROP/ALTER TABLE`、`INSERT/UPDATE/DELETE/SELECT`、`BEGIN/COMMIT/ROLLBACK`、`EXPLAIN`、`SHOW` 的常用子集。
- 表达式、函数、类型系统必须一开始就独立建模，避免后期补丁式扩展。

### 4.3 优化器

优化器不需要一开始就追求 MySQL 级别成熟度，但必须有清晰演进路线。

当前已支持：

- 基于规则的逻辑改写。
- 单表索引选择。
- 简单连接顺序选择。
- 谓词下推。
- Limit 提前终止。
- 子查询（IN / NOT IN / EXISTS / NOT EXISTS）。
- 索引 Nested-Loop Join。

持续演进：

- 基于统计信息的代价估算。
- 多表 Join 重排。
- 覆盖索引选择。
- 更完整的子查询改写与优化。

推荐先做**Volcano 模型执行器 + 轻量成本优化器**，后期再考虑向向量化执行演进。

### 4.4 执行引擎

执行引擎建议采用分层设计：

- 逻辑计划节点。
- 物理计划节点。
- 统一 `next()` 风格迭代器执行框架。
- 表扫描、索引扫描、过滤、投影、排序、聚合、嵌套循环连接等基础算子。

当前已支持算子：

- Seq Scan
- Index Scan
- Filter
- Projection
- Limit
- Sort
- Aggregate
- Nested Loop Join（含索引优化路径）

Hash Join、Merge Join、向量化批处理列为后续演进项。

### 4.5 存储引擎

如果目标是“类似 MySQL 5.7 的 OLTP 数据库”，建议首选 **B+Tree 行存储引擎**，而不是 LSM。

原因：

- 事务更新、二级索引、范围查询、行锁模型更贴近 MySQL/InnoDB 使用习惯。
- 对 `ORDER BY`、范围扫描、主键点查的行为更自然。
- 更容易让查询优化器与索引设计贴近 MySQL 用户认知。

建议存储层核心模块包括：

- Page Manager：页分配、页回收、页校验。
- Buffer Pool：页缓存、脏页刷盘、淘汰策略。
- Record Format：变长列、NULL Bitmap、版本信息。
- B+Tree Index：主键索引、二级索引、唯一索引。
- Free Space Manager：页内/段内空间管理。
- Checkpoint：一致性刷盘与恢复截断点。

### 4.6 事务、锁与隔离级别

这是数据库内核最难的部分之一，也是和“能跑 SQL”拉开差距的核心。

当前已支持：

- ACID 事务。
- MVCC（行携带 `lsn` + `txn_id`，Undo Log 快照读）。
- 行级锁、基础意向锁、死锁检测。
- 隔离级别：Read Committed、Repeatable Read。
- Gap Lock（间隙锁）：REPEATABLE READ 下 SELECT 谓词自动获取范围锁，INSERT 冲突检测，防止幻读。
- 数据持久化：DataStore 行级二进制文件格式，checkpoint 全量刷盘 + redo log 崩溃恢复。
- 在线 DDL：ADD/MODIFY/DROP COLUMN 采用 Instant 元数据变更（O(1)），读时延迟补齐默认值，共享锁允许并发。

后续演进：

- Next-Key Lock 进一步增强。
- 更完整的锁等待可观测性。
- 更精细的元数据锁。

实现建议：

- 每条记录带版本信息，例如 `txn_id`、`undo_ptr`。
- 使用 Undo Log 支持快照读与回滚。
- 使用 Redo Log 保证崩溃恢复。
- 锁管理器与事务管理器分离。

### 4.7 日志与恢复

建议采用以下日志体系：

- Redo Log：物理或逻辑物理混合日志，用于崩溃恢复。
- Undo Log：支持回滚与 MVCC 旧版本读取。
- Binlog：用于复制与外部订阅。

恢复流程建议：

1. 读取最近一次 checkpoint。
2. 重放 redo log。
3. 回滚未提交事务。
4. 重建必要内存结构。
5. 对外开放服务。

### 4.8 元数据与系统目录

建议自建 Catalog，而不是试图兼容 MySQL 系统表文件。

Catalog 至少应包含：

- Database
- Table
- Column
- Index
- Constraint
- User / Role
- Privilege
- Sequence 或内部对象编号

系统表对外可以暴露 MySQL 风格的 `information_schema` 子集，以提升兼容性。

### 4.9 安全与权限

当前已支持：

- 用户与密码认证。
- 基础库级、表级权限（GRANT/REVOKE）。
- TLS 连接。
- SQL 审计日志（脱敏）。

后续演进：

- 角色模型。
- 更完整的 `GRANT/REVOKE` 语义。
- 密码插件扩展点。
- 外部认证对接。

### 4.10 复制与高可用

如果第一阶段就做完整 MySQL 复制兼容，难度非常高。建议分层推进：

- 当前：已完成单机模式。
- 近期规划：基于自有 binlog 的主从复制。
- 长期规划：半同步复制、自动故障转移、读写分离。

非常重要的一点：

- 可以兼容 MySQL 客户端协议。
- 但不建议在早期承诺兼容 MySQL 原生复制协议。

## 5. CLI 设计

CLI 是 FYDB 的标准控制台入口，建议命名为 `fydb`。

建议包含两类模式：

- 交互式 SQL Shell。
- 管理命令模式。

### 5.1 交互式能力

- 多行 SQL 输入。
- 历史记录与补全。
- 结果表格化输出。
- 输出格式切换：table、json、csv、tsv。
- 事务状态提示。
- `\dt`、`\d table`、`\status` 这类便捷元命令。

### 5.2 管理命令

建议支持：

- `fydb connect`
- `fydb dump`
- `fydb restore`
- `fydb admin status`
- `fydb admin metrics`
- `fydb admin compact`
- `fydb admin checkpoint`

### 5.3 跨平台要求

CLI 需要明确支持：

- macOS amd64 / arm64
- Linux amd64 / arm64
- Windows amd64

实现建议：

- Rust 单二进制分发。
- 配置文件统一为 TOML 或 YAML。
- 使用同一协议库复用连接逻辑。

## 6. SDK 设计策略

这是整个项目里最容易被高估工作量的部分。正确策略不是“每种语言都重写一套数据库协议栈”，而是：

- **优先复用现有 MySQL 驱动。**
- 官方 SDK 作为增强封装层，补充 FYDB 特有能力。

### 6.1 第一阶段 SDK 策略

第一阶段建议交付：

- Java：基于 JDBC/MySQL 驱动兼容验证。
- Go：基于 `database/sql` + MySQL driver。
- Python：基于 `mysqlclient` 或 `PyMySQL` 兼容验证。
- Node.js：基于 `mysql2` 兼容验证。
- C#：基于 MySQL Connector 兼容验证。

此阶段所谓“官方 SDK”，本质上应提供：

- DSN 规范。
- 连接参数规范。
- 兼容性说明。
- 错误码映射。
- 示例工程。
- 自动化兼容测试。

### 6.2 第二阶段官方 SDK

在协议稳定后，再提供轻量官方封装：

- 统一连接配置。
- 自动重试策略。
- 连接池推荐配置。
- 指标埋点。
- 批量导入工具。
- 管理接口封装。

## 7. 能力现状与演进路线

### 7.1 当前已交付能力

已交付的核心功能（595 个单元测试，全部通过）：

- MySQL 客户端协议兼容（含 COM_STMT_PREPARE/EXECUTE 二进制协议、TLS）。
- 单机部署。
- 用户认证、GRANT/REVOKE、库表级权限。
- Database / Table / Index 元数据管理。
- 完整 DDL/DML（含 ALTER TABLE、TRUNCATE、RENAME）。
- 主键索引、唯一索引、普通二级索引。
- 事务、MVCC（Row.lsn + WAL LSN 追踪）、崩溃恢复。
- 子查询（IN / NOT IN / EXISTS / NOT EXISTS）、索引 Nested-Loop Join。
- 连接空闲超时 / 读超时可配置；后台 checkpoint 定时任务。
- 规则优化器、聚合、GROUP BY / HAVING、ORDER BY、LIMIT。
- 存储过程与函数（CREATE / DROP / CALL / SHOW PROCEDURE STATUS / SHOW CREATE PROCEDURE）。
- 触发器（CREATE / DROP TRIGGER、SHOW TRIGGERS、SHOW CREATE TRIGGER）。
- 事件调度器（CREATE / DROP / ALTER EVENT、SHOW EVENTS）。
- CLI 交互式 shell。
- CLI 交互式 shell。
- 主流语言驱动兼容验证（Java、Go、Python、Node.js、C#）。
- `ALTER TABLE ADD FULLTEXT INDEX [USING BTREE|HASH]`（作为非唯一普通索引处理）。
- `AUTO_INCREMENT` 属性完整展示：DESCRIBE Extra 列、SHOW CREATE TABLE 均正确反映，ALTER TABLE 操作时正确传递。
- `DECIMAL(P,S)` 精度与小数位边界校验（错误 1264，SQLSTATE 22003）。

### 7.2 持续演进项

以下已完成项：

- ✅ B+Tree 全面替换 BTreeMap 作为索引主查询路径（Join NLJ、build_index_access_candidate、index_extremum、index_count 四处查询站点已使用 BPlusTree.range_scan()）。
- ✅ GIS 函数接入 SQL 表达式层（ST_GeomFromText/ST_AsText/ST_Distance/ST_Within/ST_Contains 已接入 evaluate_builtin_function()）。
- ✅ 分区定义接入 `CREATE TABLE ... PARTITION BY RANGE|LIST(col)` 语法。
- ✅ GROUP BY 多列别名投影边界场景修复。
- ✅ Binlog 主从复制流协议基础能力（COM_REGISTER_SLAVE / COM_BINLOG_DUMP、broadcast channel、心跳保活）。
- ✅ Page-native 全表扫描（scan_rows_with_predicates 从 TableHeap 逐页读取并逐页过滤谓词）。

待持续演进项：

- 更强优化器（基于统计信息的代价估算、多表 Join 重排）。
- 统计信息收集。
- 更完整权限模型（角色、外部认证）。
- 更多 MySQL 语法与函数兼容。

### 7.3 长期规划

- 高可用。
- 监控告警体系。
- 热点页治理。
- 资源隔离。
- 更完整的兼容层。

## 8. 推荐仓库结构

## 8. 当前仓库结构

```text
fydb/
  docs/
    fydb-design-analysis.md
    fydb-server-module-design.md
    fydb-v1-scope.md
  crates/
    fydb-common/      # 错误类型、配置模型、公共基础类型
    fydb-protocol/    # MySQL 协议包编解码
    fydb-session/     # 连接状态、会话上下文、事务状态
    fydb-sql/         # SQL 解析器、AST、DDL/DML 建模
    fydb-storage/     # Page/BufferPool/SlottedPage/BPlusTree/GIS/分区路由
    fydb-server/      # 服务进程、执行引擎、事务管理、权限、Binlog、Metrics
    fydb-cli/         # 官方 CLI、交互式 shell、管理命令
  sdk/
    spec/
    java/
    go/
    python/
    nodejs/
    dotnet/
  tests/
    sqllogic/
    protocol/
    recovery/
    compatibility/
    compatibility/
```

## 9. 测试与质量保障

数据库项目的核心不只是功能测试，而是“一致性、恢复性、兼容性、性能稳定性”。

建议测试体系包括：

- SQL 语义测试。
- MySQL 驱动兼容测试。
- 崩溃恢复测试。
- 并发事务测试。
- 锁冲突与死锁测试。
- 长稳压测。
- 升级回归测试。

建议引入：

- `sqllogictest` 风格测试。
- 随机 SQL 生成测试。
- 故障注入测试。
- WAL/恢复回放一致性测试。

## 10. 主要风险评估

### 10.1 最大风险不是编码，而是范围失控

“类似 MySQL 5.7”这句话如果没有边界，会导致项目无限膨胀。必须明确：

- 是协议兼容，还是文件格式兼容。
- 是常用 SQL 兼容，还是全部行为兼容。
- 是先单机，还是先高可用。
- 是做数据库内核，还是顺带做完整运维平台。

### 10.2 难点排序

按工程难度排序，通常是：

1. 事务 + MVCC + 锁
2. 崩溃恢复
3. 优化器正确性与性能
4. MySQL 协议兼容细节
5. 复制一致性
6. Windows 文件系统与 I/O 语义差异

### 10.3 Windows 支持的现实建议

如果要求服务端也完整支持 Windows，需要尽早做 I/O 抽象层，避免代码深度绑定 Linux 行为。

建议策略：

- CLI：第一天就支持 macOS / Linux / Windows。
- Server：架构上跨平台，生产优先支持 Linux，macOS/Windows 先作为开发和测试平台。

## 11. 开发阶段建议

### 阶段 0：设计冻结

- 冻结协议兼容目标。
- 冻结 SQL 范围。
- 冻结事务模型。
- 冻结页格式、日志格式、Catalog 模型。

### 阶段 1：跑通骨架

- 握手认证。
- 内存表。
- 简单 SQL。
- CLI 连接查询。

### 阶段 2：落地存储内核

- 页管理。
- B+Tree。
- Redo/Undo。
- MVCC。
- 崩溃恢复。

### 阶段 3：增强 SQL 能力

- DDL 完整度提升。
- 索引优化。
- Prepared Statement。
- `EXPLAIN`。

### 阶段 4：复制与运维

- Binlog。
- 主从复制。
- 备份恢复。
- 指标与诊断工具。

## 12. 人力与周期预估

如果目标是"可用的数据库内核"，比较现实的投入大致为：

- 6 到 10 人核心团队。
- 9 到 12 个月完成首个可用版本。
- 18 到 24 个月进入较成熟版本。

关键角色至少应包括：

- 存储引擎
- 事务恢复
- SQL/优化器
- 协议/客户端
- 测试与质量工程

如果团队低于 4 人，又希望短期内实现“接近完整 MySQL 5.7”，风险极高。

## 13. 结论与推荐决策

基于当前目标，最合理的总体方案是：

1. 采用 Rust 构建服务端和 CLI。
2. 兼容 MySQL 客户端协议，优先复用现有 MySQL 驱动生态。
3. 以 B+Tree 行存储 + MVCC + Redo/Undo 为核心内核架构。
4. 先聚焦单机事务型数据库，不一开始承诺完整复制、高可用、全部 MySQL 5.7 特性。
5. SDK 第一阶段以兼容验证和轻量封装为主，不重复造协议轮子。

如果按这个方向推进，FYDB 的落地路径会比较清晰：

- 先做“能接、能查、能事务、能恢复”的数据库。
- 再做“更像 MySQL”的兼容层和生态能力。
- 最后再做复制、高可用和企业级增强。

## 14. 下一步建议

在这份分析文档基础上，建议下一步立即产出三份文档：

- 《功能范围与进度》
- 《服务端模块详细设计》
- 《协议兼容与 SDK 接入设计》

这样就可以从“总体分析”进入“可拆任务、可排期、可编码”的阶段。
