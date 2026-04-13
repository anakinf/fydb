# FYDB 服务端模块详细设计

## 1. 模块划分原则

FYDB 服务端采用“协议层、会话层、SQL 层、存储层、事务层、运维层”分层设计，避免网络协议、SQL 语义、执行器、存储引擎互相耦合。

## 2. 当前 crate 映射

- `fydb-common`
  - 错误类型
  - 配置模型
  - 公共基础类型
- `fydb-protocol`
  - MySQL 风格协议包
  - 握手包
  - 错误包
  - 包帧读写
- `fydb-session`
  - 连接状态
  - 会话上下文
  - 事务状态视图
- `fydb-sql`
- `fydb-sql`
  - MySQL 方言解析器（自研，含 DDL/DML/事务/SHOW 全覆盖）
  - AST / Binder / 语句模型
- `fydb-storage`
  - Page/BufferPool/SlottedPage/BPlusTree 基础实现
  - GIS 空间模块（Point/LineString/Polygon、WKT、ST_Distance/ST_Within/ST_Contains）
  - 分区路由模块（RANGE/LIST）
  - Record 编解码
- `fydb-server`
  - 服务进程
  - 监听器
  - 连接生命周期管理
- `fydb-cli`
- `fydb-cli`
  - 官方 CLI（含交互式 shell）
  - 管理命令（checkpoint、backup、restore、grants 等）

## 3. 连接生命周期

当前设计的标准连接路径：

1. 客户端连接 TCP 端口
2. 服务端发送 HandshakeV10
3. 客户端发送登录响应包
4. 服务端进入鉴权流程
5. 鉴权成功后进入会话命令处理循环
6. 会话提交 SQL 到 SQL 层执行

全部 6 步均已落地。连接支持空闲超时（`idle_timeout_ms`，默认 8 h）和读超时（`read_timeout_ms`，默认 30 s）；TLS 支持已集成；`max_connections` 超限时返回 MySQL 1040 错误。

## 4. 当前实现状态

### 4.1 协议层（已完成）

- 登录响应包解析 ✓
- OK/ERR/EOF 包 ✓
- 能力协商与基础错误码 ✓
- `COM_QUERY`、`COM_PING`、`COM_QUIT`、`COM_INIT_DB`、`COM_STATISTICS` ✓
- `COM_STMT_PREPARE / COM_STMT_EXECUTE` 二进制协议（null-bitmap、全类型解码、`?` 参数替换） ✓
- TLS ✓

### 4.2 会话层（已完成）

- session id 与 connection id 分离 ✓
- 当前库、autocommit、事务状态 ✓
- 系统变量视图 ✓
- Prepared Statement 缓存（`PreparedStatement { sql, param_count }`） ✓

### 4.3 SQL 层（已完成）

- MySQL 方言解析器（自研，总测试 595 个，全部通过） ✓
- DDL/DML 全覆盖，含 `ALTER TABLE`（含 `ADD FULLTEXT INDEX`）、`TRUNCATE`、`RENAME` ✓
- 子查询：`IN (SELECT …)`、`NOT IN`、`EXISTS`、`NOT EXISTS` ✓
- 聚合、`GROUP BY / HAVING`、`ORDER BY`、`LIMIT` ✓
- `EXPLAIN` 基础框架 ✓

### 4.4 存储层（已完成）

- 内存 Catalog + 行存储（当前主执行路径） ✓
- `Page`、`BufferPool`、`SlottedPage`、`BPlusTree` 基础模块已实现 ✓
- 页式存储已接入 DataStore 持久化路径（TableHeap 后端） ✓
- B+Tree 已集成到 IndexCatalog 中 ✓
- GIS 空间模块：Point/LineString/Polygon 类型、WKT 解析、ST_Distance/ST_Within/ST_Contains ✓
- 分区路由模块：RANGE/LIST 分区定义与路由算法 ✓

补充说明：

- 当前“有 page 模块”不等于“主执行架构已经 page-native”
- 现阶段更准确的描述是：页式存储能力已接入持久化后端，但执行器、事务可见性、锁和恢复主链路仍未完全切换到 MySQL 5.7 / InnoDB 风格的 page-native 模型
- 如果要沿这个方向演进，必须先评估对现有 SQL 语义、事务行为、索引访问、恢复流程和观测接口的影响

### 4.5 复制层（已完成基础能力）

- Binlog 模块：事务提交自动追加 BinlogEvent（GTID 追踪） ✓
- `SHOW MASTER STATUS` / `SHOW BINLOG EVENTS` / `RESET MASTER` / `PURGE BINLOG TO` ✓
- 远程 replica 流协议基础能力（COM_REGISTER_SLAVE / COM_BINLOG_DUMP 协议解码、broadcast channel 实时推送、心跳保活） ✓

### 4.6 安全加固层（已完成）

- AuditLog 审计日志：连接/断开/认证事件自动记录 ✓
- PasswordPolicy 密码策略：CREATE USER / ALTER USER 自动校验 ✓
- `SHOW AUDIT LOG [LIMIT n]` SQL 查询 ✓

### 4.7 可观测性层（已完成）

- MetricsRegistry：17 计数器 + 4 仪表 + 延迟直方图 ✓
- `SHOW METRICS [LIKE '...']` SQL 查询 ✓
- Prometheus 文本格式导出（`export_prometheus()`） ✓

## 5. 关键约束

- 协议层不得直接依赖存储层
- 执行器不得感知 TCP 连接
- 存储层错误要可映射成协议错误码
- 会话状态必须能独立于具体连接测试

## 6. 可演进性要求

为后续商用能力演进，当前实现已落地以下扩展点：

- TLS 接入点 ✓（已集成）
- 指标埋点 ✓（MetricsRegistry，17 计数器 + 4 仪表 + 延迟直方图）
- 审计日志 ✓（AuditLog 环形缓冲区，连接/断开/认证事件自动记录）
- 认证插件扩展点 ✓（PasswordPolicy 密码策略）
- Binlog 扩展点 ✓（Binlog 模块，事务 GTID 追踪）

## 7. 目标演进：Page-Native 执行架构

为了更接近 MySQL 5.7 / InnoDB 的内核行为，FYDB 后续可以考虑把当前执行架构进一步演进为 page-native 形态。

这里的“page-native”不是指简单拥有 `Page`、`BufferPool`、`SlottedPage`，而是指：

- 扫描、过滤、投影、更新定位尽量围绕页内记录和记录迭代器展开
- 锁尽量绑定到索引记录、记录范围或页感知的数据结构
- MVCC 版本链、undo/recovery 与物理记录布局形成统一模型
- 索引访问路径、回表、可见性判断和恢复逻辑共享更接近真实存储引擎的抽象

如果要推进这一方向，必须先完成三件事：

1. 影响评估
   明确对当前 DDL、DML、事务、锁、恢复、binlog、SHOW 接口的影响

2. 迁移策略
   明确是一次切换、双路径过渡，还是分层替换

3. 文档对齐
   同步更新范围文档、路线图、QA 标准和测试流程，避免“代码要重构，但文档还在按旧架构描述”

在这三件事完成之前，不应把 FYDB 对外描述成“已经具备 MySQL 5.7 / InnoDB 风格的彻底 page-native 执行架构”。
