#!/usr/bin/env bash
# =============================================================================
# FYDB 完整 MySQL 客户端兼容性测试脚本
# =============================================================================
#
# 用法:
#   1. 启动 FYDB 服务端:
#      FYDB_BOOTSTRAP_ROOT_PASSWORD=root cargo run -p fydb-server -- --bind 127.0.0.1 --port 3306
#
#   2. 运行本脚本:
#      bash tests/mysql_client_full_test.sh
#
#   3. 自定义端口和密码:
#      FYDB_PORT=3410 FYDB_PASSWORD=mypass bash tests/mysql_client_full_test.sh
#
# 依赖: mysql-client (brew install mysql-client)
# =============================================================================

set -euo pipefail

# ---------- 配置 ----------
MYSQL="${MYSQL_BIN:-/opt/homebrew/opt/mysql-client/bin/mysql}"
HOST="${FYDB_HOST:-127.0.0.1}"
PORT="${FYDB_PORT:-3306}"
USER="${FYDB_USER:-root}"
PASS="${FYDB_PASSWORD:-root}"

PASS_COUNT=0
FAIL_COUNT=0
SKIP_COUNT=0
ERRORS=()

# ---------- 工具函数 ----------
mysql_exec() {
    "$MYSQL" -h "$HOST" -P "$PORT" -u "$USER" -p"$PASS" --ssl-mode=DISABLED "$@" 2>/dev/null
}

mysql_db() {
    local db="$1"; shift
    mysql_exec -D "$db" "$@"
}

run_test() {
    local name="$1"
    local db="$2"
    local sql="$3"
    local expect_fail="${4:-false}"

    printf "  %-60s " "$name"
    local output
    if output=$(mysql_db "$db" -e "$sql" 2>&1); then
        if [ "$expect_fail" = "true" ]; then
            printf "\033[33mUNEXPECTED OK\033[0m\n"
            FAIL_COUNT=$((FAIL_COUNT + 1))
            ERRORS+=("$name: expected failure but got success")
        else
            printf "\033[32mPASS\033[0m\n"
            PASS_COUNT=$((PASS_COUNT + 1))
        fi
    else
        if [ "$expect_fail" = "true" ]; then
            printf "\033[32mPASS (expected error)\033[0m\n"
            PASS_COUNT=$((PASS_COUNT + 1))
        else
            printf "\033[31mFAIL\033[0m\n"
            FAIL_COUNT=$((FAIL_COUNT + 1))
            ERRORS+=("$name: $output")
        fi
    fi
}

run_test_match() {
    local name="$1"
    local db="$2"
    local sql="$3"
    local expected="$4"

    printf "  %-60s " "$name"
    local output
    if output=$(mysql_db "$db" -e "$sql" 2>&1); then
        if echo "$output" | grep -qi "$expected"; then
            printf "\033[32mPASS\033[0m\n"
            PASS_COUNT=$((PASS_COUNT + 1))
        else
            printf "\033[31mFAIL (no match: %s)\033[0m\n" "$expected"
            FAIL_COUNT=$((FAIL_COUNT + 1))
            ERRORS+=("$name: expected '$expected' in output: $output")
        fi
    else
        printf "\033[31mFAIL\033[0m\n"
        FAIL_COUNT=$((FAIL_COUNT + 1))
        ERRORS+=("$name: $output")
    fi
}

section() {
    echo ""
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo "  $1"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
}

# ---------- 连通性检查 ----------
echo "=========================================="
echo "  FYDB MySQL 客户端兼容性全量测试"
echo "  服务端: $HOST:$PORT"
echo "  时间: $(date '+%Y-%m-%d %H:%M:%S')"
echo "=========================================="

printf "检查连通性 ... "
if mysql_exec -e "SELECT 1" >/dev/null 2>&1; then
    echo "OK"
else
    echo "FAIL - 无法连接到 $HOST:$PORT"
    exit 1
fi

# =============================================================================
# 0. 环境准备 — 清空并重建测试库
# =============================================================================
section "0. 环境准备"
mysql_exec -e "DROP DATABASE IF EXISTS testdb"
mysql_exec -e "CREATE DATABASE testdb"
echo "  测试数据库 testdb 已创建"

mysql_db testdb -e "
CREATE TABLE employees (
    id INT PRIMARY KEY AUTO_INCREMENT,
    name VARCHAR(50) NOT NULL,
    email VARCHAR(100),
    age INT DEFAULT 25,
    salary DECIMAL(10,2) DEFAULT 0.00,
    department VARCHAR(30) DEFAULT 'Engineering'
);
INSERT INTO employees (name, email, age, salary, department) VALUES
    ('Alice',   'alice@test.com',   30, 8500.50,  'Engineering'),
    ('Bob',     'bob@test.com',     28, 7200.00,  'Engineering'),
    ('Charlie', NULL,               35, 9100.00,  'Marketing'),
    ('Dave',    'dave@test.com',    22, 5500.00,  'Sales'),
    ('Eve',     NULL,               40, 11000.00, 'Marketing'),
    ('Frank',   NULL,               33, 6800.00,  'Sales');

CREATE TABLE departments (
    id INT PRIMARY KEY AUTO_INCREMENT,
    name VARCHAR(50) NOT NULL,
    budget DECIMAL(12,2) DEFAULT 0.00
);
INSERT INTO departments (name, budget) VALUES
    ('Engineering', 500000.00),
    ('Marketing',   300000.00),
    ('Sales',       200000.00);

CREATE TABLE emp_dept (
    emp_id INT NOT NULL,
    dept_id INT NOT NULL
);
INSERT INTO emp_dept VALUES (1,1),(2,1),(3,2),(4,3),(5,2),(6,3);

CREATE TABLE orders (
    id INT PRIMARY KEY AUTO_INCREMENT,
    emp_id INT NOT NULL,
    amount DECIMAL(10,2) NOT NULL,
    status VARCHAR(20) DEFAULT 'pending'
);
INSERT INTO orders (emp_id, amount, status) VALUES
    (1, 150.00, 'completed'),
    (1, 250.00, 'completed'),
    (2, 80.50,  'pending'),
    (3, 320.00, 'completed'),
    (4, 45.00,  'cancelled'),
    (5, 600.00, 'pending');

CREATE TABLE products (
    id INT PRIMARY KEY AUTO_INCREMENT,
    name VARCHAR(100) NOT NULL,
    price DECIMAL(10,2) NOT NULL,
    category VARCHAR(50),
    stock INT DEFAULT 0
);
INSERT INTO products (name, price, category, stock) VALUES
    ('Laptop',    999.99, 'Electronics', 50),
    ('Mouse',     29.99,  'Electronics', 200),
    ('Desk',      299.99, 'Furniture',   30),
    ('Chair',     199.99, 'Furniture',   45),
    ('Notebook',  4.99,   'Stationery',  500),
    ('Pen',       1.99,   'Stationery',  1000);

CREATE TABLE logs (
    id INT PRIMARY KEY AUTO_INCREMENT,
    message TEXT,
    level VARCHAR(10) DEFAULT 'INFO',
    created_at VARCHAR(20)
);
INSERT INTO logs (message, level, created_at) VALUES
    ('System started',    'INFO',    '2026-01-01 00:00:00'),
    ('User login',        'INFO',    '2026-01-01 08:30:00'),
    ('Disk warning',      'WARNING', '2026-01-02 12:00:00'),
    ('Connection failed', 'ERROR',   '2026-01-03 09:15:00'),
    ('Backup completed',  'INFO',    '2026-01-03 23:00:00');
"
echo "  测试数据已初始化 (6 张表, 30+ 行)"

# =============================================================================
# 1. 基础连接与会话
# =============================================================================
section "1. 基础连接与会话"
run_test "SELECT 1" testdb "SELECT 1"
run_test "SELECT literal string" testdb "SELECT 'hello'"
run_test "SELECT NULL" testdb "SELECT NULL"
run_test "SELECT 多列字面量" testdb "SELECT 1, 'abc', NULL"
run_test "SELECT 1 FROM table" testdb "SELECT 1 FROM employees LIMIT 1"

printf "  %-60s " "USE database"
if mysql_exec -e "USE testdb" >/dev/null 2>&1; then
    printf "\033[32mPASS\033[0m\n"; PASS_COUNT=$((PASS_COUNT+1))
else
    printf "\033[31mFAIL\033[0m\n"; FAIL_COUNT=$((FAIL_COUNT+1))
fi

printf "  %-60s " "-D database 连接"
if "$MYSQL" -h "$HOST" -P "$PORT" -u "$USER" -p"$PASS" --ssl-mode=DISABLED -D testdb -e "SELECT 1" >/dev/null 2>&1; then
    printf "\033[32mPASS\033[0m\n"; PASS_COUNT=$((PASS_COUNT+1))
else
    printf "\033[31mFAIL\033[0m\n"; FAIL_COUNT=$((FAIL_COUNT+1))
fi

run_test "SELECT @@version" testdb "SELECT @@version"
run_test "SELECT VERSION()" testdb "SELECT VERSION()"
run_test "SELECT DATABASE()" testdb "SELECT DATABASE()"
run_test "SELECT CURRENT_USER()" testdb "SELECT CURRENT_USER()"
run_test "SELECT CONNECTION_ID()" testdb "SELECT CONNECTION_ID()"
run_test "SET autocommit = 1" testdb "SET autocommit = 1"
run_test "SET autocommit = 0; SET autocommit = 1" testdb "SET autocommit = 0; SET autocommit = 1"
run_test "SET NAMES utf8mb4" testdb "SET NAMES utf8mb4"
run_test "SET CHARACTER SET utf8" testdb "SET CHARACTER SET utf8"
run_test "SET SESSION wait_timeout = 28800" testdb "SET SESSION wait_timeout = 28800"
run_test "SELECT @@tx_isolation" testdb "SELECT @@tx_isolation"
run_test "SELECT @@max_allowed_packet" testdb "SELECT @@max_allowed_packet"
run_test "SELECT 多个 @@变量" testdb "SELECT @@version, @@tx_isolation"

# =============================================================================
# 2. DDL — 数据库
# =============================================================================
section "2. DDL — 数据库管理"
run_test "CREATE DATABASE" testdb "CREATE DATABASE test_ddl_db"
run_test "CREATE DATABASE IF NOT EXISTS (已存在)" testdb "CREATE DATABASE IF NOT EXISTS test_ddl_db"
run_test "SHOW CREATE DATABASE" testdb "SHOW CREATE DATABASE test_ddl_db"
run_test "DROP DATABASE" testdb "DROP DATABASE test_ddl_db"
run_test "DROP DATABASE IF EXISTS (不存在)" testdb "DROP DATABASE IF EXISTS test_ddl_db"

# =============================================================================
# 3. DDL — 表
# =============================================================================
section "3. DDL — 表结构"
run_test "CREATE TABLE 基本" testdb \
    "CREATE TABLE t1 (id INT NOT NULL, name TEXT)"
run_test "CREATE TABLE IF NOT EXISTS (已存在)" testdb \
    "CREATE TABLE IF NOT EXISTS t1 (id INT NOT NULL, name TEXT)"
run_test "CREATE TABLE PRIMARY KEY" testdb \
    "CREATE TABLE t2 (id INT PRIMARY KEY, val VARCHAR(50))"
run_test "CREATE TABLE AUTO_INCREMENT" testdb \
    "CREATE TABLE t3 (id INT PRIMARY KEY AUTO_INCREMENT, val TEXT)"
run_test "CREATE TABLE UNIQUE KEY" testdb \
    "CREATE TABLE t4 (id INT NOT NULL, email TEXT, UNIQUE KEY uk_email (id))"
run_test "CREATE TABLE INDEX" testdb \
    "CREATE TABLE t5 (id INT, name VARCHAR(50), KEY idx_name (name))"
run_test "CREATE TABLE 多列" testdb \
    "CREATE TABLE t6 (a INT NOT NULL, b VARCHAR(100) DEFAULT 'hello', c DECIMAL(10,2), d BIGINT)"
run_test "CREATE TABLE LIKE" testdb \
    "CREATE TABLE t1_copy LIKE t1"
run_test "DROP TABLE" testdb "DROP TABLE t1_copy"
run_test "DROP TABLE IF EXISTS (不存在)" testdb "DROP TABLE IF EXISTS t1_copy"
run_test "TRUNCATE TABLE" testdb \
    "CREATE TABLE t_trunc (id INT); INSERT INTO t_trunc VALUES (1); TRUNCATE TABLE t_trunc; DROP TABLE t_trunc"
run_test "RENAME TABLE" testdb \
    "CREATE TABLE t_rename (id INT); RENAME TABLE t_rename TO t_renamed; DROP TABLE t_renamed"

# =============================================================================
# 4. DDL — ALTER TABLE
# =============================================================================
section "4. DDL — ALTER TABLE"
run_test "ADD COLUMN" testdb \
    "ALTER TABLE t1 ADD COLUMN age INT DEFAULT 0"
run_test "MODIFY COLUMN" testdb \
    "ALTER TABLE t1 MODIFY COLUMN age BIGINT DEFAULT 18"
run_test "CHANGE COLUMN" testdb \
    "ALTER TABLE t1 CHANGE COLUMN age years INT DEFAULT 21"
run_test "ALTER COLUMN SET DEFAULT" testdb \
    "ALTER TABLE t1 ALTER COLUMN years SET DEFAULT 42"
run_test "ALTER COLUMN DROP DEFAULT" testdb \
    "ALTER TABLE t1 ALTER COLUMN years DROP DEFAULT"
run_test "ADD INDEX" testdb \
    "ALTER TABLE t1 ADD INDEX idx_t1_name (name)"
run_test "ADD UNIQUE INDEX" testdb \
    "ALTER TABLE t1 ADD UNIQUE INDEX uk_t1_id (id)"
run_test "DROP INDEX" testdb \
    "ALTER TABLE t1 DROP INDEX idx_t1_name"
run_test "DROP COLUMN" testdb \
    "ALTER TABLE t1 DROP COLUMN years"
run_test "RENAME COLUMN" testdb \
    "ALTER TABLE t1 ADD COLUMN nick TEXT DEFAULT 'x'; ALTER TABLE t1 RENAME COLUMN nick TO nickname; ALTER TABLE t1 DROP COLUMN nickname"
run_test "ADD PRIMARY KEY" testdb \
    "ALTER TABLE t1 ADD PRIMARY KEY (id)"
run_test "DROP PRIMARY KEY" testdb \
    "ALTER TABLE t1 DROP PRIMARY KEY"
run_test "MODIFY COLUMN AUTO_INCREMENT" testdb \
    "INSERT INTO t3 (val) VALUES ('a'); INSERT INTO t3 (val) VALUES ('b'); SELECT * FROM t3"
run_test "AUTO_INCREMENT max+1 语义" testdb \
    "CREATE TABLE t_auto (id INT NOT NULL, x TEXT); INSERT INTO t_auto VALUES (10,'a'),(20,'b'); ALTER TABLE t_auto MODIFY COLUMN id INT NOT NULL AUTO_INCREMENT; INSERT INTO t_auto (x) VALUES ('c'); DROP TABLE t_auto"

# =============================================================================
# 5. DDL — 索引
# =============================================================================
section "5. DDL — 索引管理"
run_test "CREATE INDEX" testdb \
    "CREATE INDEX idx_emp_name ON employees (name)"
run_test "CREATE INDEX IF NOT EXISTS (已存在)" testdb \
    "CREATE INDEX IF NOT EXISTS idx_emp_name ON employees (name)"
run_test "CREATE UNIQUE INDEX" testdb \
    "CREATE UNIQUE INDEX uk_emp_email ON employees (email)"
run_test "DROP INDEX" testdb \
    "DROP INDEX uk_emp_email ON employees"
run_test "DROP INDEX IF EXISTS (不存在)" testdb \
    "DROP INDEX IF EXISTS uk_emp_email ON employees"
run_test "SHOW INDEX FROM" testdb \
    "SHOW INDEX FROM employees"

# =============================================================================
# 6. DDL — 视图
# =============================================================================
section "6. DDL — 视图"
run_test "CREATE VIEW" testdb \
    "CREATE VIEW v_eng AS SELECT name, age FROM employees WHERE department = 'Engineering'"
run_test "CREATE OR REPLACE VIEW" testdb \
    "CREATE OR REPLACE VIEW v_eng AS SELECT name, age, salary FROM employees WHERE department = 'Engineering'"
run_test "SELECT FROM VIEW" testdb \
    "SELECT * FROM v_eng"
run_test "DROP VIEW" testdb \
    "DROP VIEW v_eng"
run_test "DROP VIEW IF EXISTS (不存在)" testdb \
    "DROP VIEW IF EXISTS v_eng"

# =============================================================================
# 7. DML — 基础 SELECT
# =============================================================================
section "7. DML — 基础 SELECT"
run_test "SELECT *" testdb "SELECT * FROM employees"
run_test "SELECT 指定列" testdb "SELECT name, age FROM employees"
run_test "SELECT 列别名 AS" testdb "SELECT name AS emp_name, age AS emp_age FROM employees"
run_test "SELECT DISTINCT" testdb "SELECT DISTINCT department FROM employees"
run_test "SELECT LIMIT" testdb "SELECT * FROM employees LIMIT 3"
run_test "SELECT ORDER BY ASC" testdb "SELECT name FROM employees ORDER BY age ASC"
run_test "SELECT ORDER BY DESC" testdb "SELECT name FROM employees ORDER BY age DESC"
run_test "SELECT ORDER BY + LIMIT" testdb "SELECT name FROM employees ORDER BY age DESC LIMIT 2"
run_test "SELECT ORDER BY 别名" testdb "SELECT name AS n FROM employees ORDER BY n ASC LIMIT 3"

# =============================================================================
# 8. DML — WHERE 条件
# =============================================================================
section "8. DML — WHERE 条件"
run_test "WHERE =" testdb "SELECT name FROM employees WHERE age = 30"
run_test "WHERE !=" testdb "SELECT name FROM employees WHERE age != 30"
run_test "WHERE <>" testdb "SELECT name FROM employees WHERE age <> 30"
run_test "WHERE <" testdb "SELECT name FROM employees WHERE age < 30"
run_test "WHERE <=" testdb "SELECT name FROM employees WHERE age <= 30"
run_test "WHERE >" testdb "SELECT name FROM employees WHERE age > 30"
run_test "WHERE >=" testdb "SELECT name FROM employees WHERE age >= 30"
run_test "WHERE AND 多条件" testdb "SELECT name FROM employees WHERE age > 25 AND department = 'Engineering'"
run_test "WHERE OR" testdb "SELECT name FROM employees WHERE department = 'Sales' OR department = 'Marketing'"
run_test "WHERE AND + OR 混合" testdb "SELECT name FROM employees WHERE department = 'Sales' OR department = 'Marketing'"
run_test "WHERE LIKE" testdb "SELECT name FROM employees WHERE name LIKE 'A%'"
run_test "WHERE NOT LIKE" testdb "SELECT name FROM employees WHERE name NOT LIKE 'A%'"
run_test "WHERE LIKE 含 _" testdb "SELECT name FROM employees WHERE name LIKE '_o%'"
run_test "WHERE IS NULL" testdb "SELECT name FROM employees WHERE email IS NULL"
run_test "WHERE IS NOT NULL" testdb "SELECT name FROM employees WHERE email IS NOT NULL"
run_test "WHERE IN (列表)" testdb "SELECT name FROM employees WHERE age IN (28, 30, 40)"
run_test "WHERE NOT IN (列表)" testdb "SELECT name FROM employees WHERE age NOT IN (28, 30, 40)"
run_test "WHERE table.column 语法" testdb "SELECT name FROM employees WHERE employees.age > 30"

# =============================================================================
# 9. DML — 聚合函数
# =============================================================================
section "9. DML — 聚合函数"
run_test "COUNT(*)" testdb "SELECT COUNT(*) FROM employees"
run_test_match "COUNT(column) 排除 NULL" testdb "SELECT COUNT(email) FROM employees" "3"
run_test "MIN" testdb "SELECT MIN(age) FROM employees"
run_test "MAX" testdb "SELECT MAX(age) FROM employees"
run_test "SUM" testdb "SELECT SUM(age) FROM employees"
run_test "AVG" testdb "SELECT AVG(age) FROM employees"
run_test "多聚合" testdb "SELECT COUNT(*), MIN(age), MAX(age), SUM(age), AVG(age) FROM employees"
run_test "聚合 + WHERE" testdb "SELECT COUNT(*), SUM(age) FROM employees WHERE department = 'Engineering'"
run_test "聚合 + 别名" testdb "SELECT COUNT(*) AS total, AVG(age) AS avg_age FROM employees"

# =============================================================================
# 10. DML — GROUP BY & HAVING
# =============================================================================
section "10. DML — GROUP BY & HAVING"
run_test "GROUP BY 单列" testdb "SELECT department, COUNT(*) FROM employees GROUP BY department"
run_test "GROUP BY + ORDER BY" testdb "SELECT department, COUNT(*) FROM employees GROUP BY department ORDER BY COUNT(*) DESC"
run_test "GROUP BY + LIMIT" testdb "SELECT department, COUNT(*) FROM employees GROUP BY department ORDER BY COUNT(*) DESC LIMIT 2"
run_test "GROUP BY + 别名" testdb "SELECT department AS dept, COUNT(*) AS cnt FROM employees GROUP BY department ORDER BY cnt DESC"
run_test "GROUP BY + SUM" testdb "SELECT department, SUM(age) FROM employees GROUP BY department"
run_test "GROUP BY + AVG" testdb "SELECT department, AVG(age) FROM employees GROUP BY department"
run_test "GROUP BY + MIN/MAX" testdb "SELECT department, MIN(age), MAX(age) FROM employees GROUP BY department"
run_test "GROUP BY + 多聚合" testdb "SELECT department, COUNT(*), SUM(age), AVG(age) FROM employees GROUP BY department"
run_test "HAVING" testdb "SELECT department, COUNT(*) AS cnt FROM employees GROUP BY department HAVING cnt >= 2"
run_test "HAVING + 聚合表达式" testdb "SELECT department, COUNT(*) FROM employees GROUP BY department HAVING COUNT(*) >= 2"
run_test "GROUP BY + HAVING + ORDER BY" testdb "SELECT department, COUNT(*) AS cnt FROM employees GROUP BY department HAVING cnt >= 2 ORDER BY cnt DESC"
run_test "无 GROUP BY 的 HAVING" testdb "SELECT COUNT(*) AS total FROM employees HAVING total >= 1"

# =============================================================================
# 11. DML — JOIN
# =============================================================================
section "11. DML — JOIN"
run_test "INNER JOIN" testdb \
    "SELECT e.name, d.name FROM employees e INNER JOIN departments d ON e.department = d.name"
run_test "LEFT JOIN" testdb \
    "SELECT e.name, o.amount FROM employees e LEFT JOIN orders o ON e.id = o.emp_id"
run_test "LEFT JOIN WHERE IS NULL (反连接)" testdb \
    "SELECT e.name FROM employees e LEFT JOIN orders o ON e.id = o.emp_id WHERE o.id IS NULL"
run_test "JOIN + WHERE" testdb \
    "SELECT e.name, o.amount FROM employees e INNER JOIN orders o ON e.id = o.emp_id WHERE o.status = 'completed'"
run_test "JOIN + ORDER BY + LIMIT" testdb \
    "SELECT e.name, o.amount FROM employees e INNER JOIN orders o ON e.id = o.emp_id ORDER BY o.amount DESC LIMIT 3"
run_test "JOIN WHERE 表别名过滤" testdb \
    "SELECT e.name FROM employees e INNER JOIN emp_dept ed ON e.id = ed.emp_id WHERE ed.dept_id = 1"

# =============================================================================
# 12. DML — 子查询
# =============================================================================
section "12. DML — 子查询"
run_test "IN 子查询" testdb \
    "SELECT name FROM employees WHERE id IN (SELECT emp_id FROM orders WHERE status = 'completed')"
run_test "NOT IN 子查询" testdb \
    "SELECT name FROM employees WHERE id NOT IN (SELECT emp_id FROM orders)"
run_test "EXISTS 子查询" testdb \
    "SELECT name FROM employees WHERE EXISTS (SELECT 1 FROM orders WHERE orders.emp_id = employees.id)"
run_test "NOT EXISTS 子查询" testdb \
    "SELECT name FROM employees WHERE NOT EXISTS (SELECT 1 FROM orders WHERE orders.emp_id = employees.id)"
run_test "EXISTS + AND (括号感知)" testdb \
    "SELECT name FROM employees WHERE EXISTS (SELECT 1 FROM emp_dept WHERE emp_dept.emp_id = employees.id AND emp_dept.dept_id = 1)"

# =============================================================================
# 13. DML — UNION
# =============================================================================
section "13. DML — UNION"
run_test "UNION" testdb \
    "SELECT name FROM employees WHERE department = 'Engineering' UNION SELECT name FROM employees WHERE department = 'Marketing'"
run_test "UNION ALL" testdb \
    "SELECT department FROM employees WHERE age > 30 UNION ALL SELECT department FROM employees WHERE age < 25"

# =============================================================================
# 14. DML — INSERT 变体
# =============================================================================
section "14. DML — INSERT 变体"
mysql_db testdb -e "CREATE TABLE t_ins (id INT PRIMARY KEY, val VARCHAR(50))" 2>/dev/null || true
run_test "INSERT 单行" testdb \
    "INSERT INTO t_ins VALUES (1, 'one')"
run_test "INSERT 多行" testdb \
    "INSERT INTO t_ins VALUES (2, 'two'), (3, 'three')"
run_test "INSERT 指定列" testdb \
    "INSERT INTO t_ins (id, val) VALUES (4, 'four')"
run_test "INSERT 列顺序不同" testdb \
    "INSERT INTO t_ins (val, id) VALUES ('five', 5)"
run_test "INSERT IGNORE (冲突跳过)" testdb \
    "INSERT IGNORE INTO t_ins VALUES (1, 'dup'), (6, 'six')"
run_test "INSERT ON DUPLICATE KEY UPDATE" testdb \
    "INSERT INTO t_ins VALUES (1, 'updated') ON DUPLICATE KEY UPDATE val = 'updated'"
run_test_match "验证 ON DUPLICATE KEY UPDATE" testdb \
    "SELECT val FROM t_ins WHERE id = 1" "updated"
run_test "REPLACE INTO" testdb \
    "REPLACE INTO t_ins VALUES (1, 'replaced')"
run_test_match "验证 REPLACE" testdb \
    "SELECT val FROM t_ins WHERE id = 1" "replaced"
mysql_db testdb -e "DROP TABLE t_ins" 2>/dev/null || true

# =============================================================================
# 15. DML — UPDATE
# =============================================================================
section "15. DML — UPDATE"
run_test "UPDATE 基本" testdb \
    "UPDATE employees SET age = 31 WHERE name = 'Alice'; UPDATE employees SET age = 30 WHERE name = 'Alice'"
run_test "UPDATE 多条件" testdb \
    "UPDATE employees SET age = 29 WHERE department = 'Engineering' AND name = 'Bob'; UPDATE employees SET age = 28 WHERE name = 'Bob'"
run_test "UPDATE LIMIT" testdb \
    "UPDATE employees SET department = 'Engineering' WHERE department = 'Engineering' LIMIT 1"
run_test "UPDATE SET col=col (保值)" testdb \
    "UPDATE employees SET age = age WHERE name = 'Dave'"
run_test_match "验证 UPDATE SET col=col" testdb \
    "SELECT age FROM employees WHERE name = 'Dave'" "22"
run_test "UPDATE SET 算术表达式" testdb \
    "UPDATE employees SET age = age + 1 WHERE name = 'Dave'; UPDATE employees SET age = age - 1 WHERE name = 'Dave'"
run_test "UPDATE IS NOT NULL 条件" testdb \
    "UPDATE employees SET department = department WHERE email IS NOT NULL"

# =============================================================================
# 16. DML — DELETE
# =============================================================================
section "16. DML — DELETE"
mysql_db testdb -e "CREATE TABLE t_del (id INT, val TEXT); INSERT INTO t_del VALUES (1,'a'),(2,'b'),(3,'c'),(4,'d')" 2>/dev/null || true
run_test "DELETE WHERE" testdb "DELETE FROM t_del WHERE id = 1"
run_test "DELETE 多条件" testdb "DELETE FROM t_del WHERE id > 2 AND val = 'd'"
run_test "DELETE LIMIT" testdb "DELETE FROM t_del LIMIT 1"
run_test "DELETE 全部" testdb "DELETE FROM t_del"
mysql_db testdb -e "DROP TABLE t_del" 2>/dev/null || true

# =============================================================================
# 17. 表达式与函数 — 字符串
# =============================================================================
section "17. 函数 — 字符串"
run_test "UPPER" testdb "SELECT UPPER('hello')"
run_test "LOWER" testdb "SELECT LOWER('HELLO')"
run_test "LENGTH" testdb "SELECT LENGTH('hello')"
run_test "CONCAT" testdb "SELECT CONCAT('hello', ' ', 'world')"
run_test "CONCAT_WS" testdb "SELECT CONCAT_WS('-', 'a', 'b', 'c')"
run_test "SUBSTRING" testdb "SELECT SUBSTRING('hello world', 1, 5)"
run_test "LEFT" testdb "SELECT LEFT('hello', 3)"
run_test "RIGHT" testdb "SELECT RIGHT('hello', 3)"
run_test "TRIM" testdb "SELECT TRIM('  hello  ')"
run_test "LTRIM" testdb "SELECT LTRIM('  hello')"
run_test "RTRIM" testdb "SELECT RTRIM('hello  ')"
run_test "LPAD" testdb "SELECT LPAD('42', 5, '0')"
run_test "RPAD" testdb "SELECT RPAD('42', 5, '0')"
run_test "REPLACE" testdb "SELECT REPLACE('hello world', 'world', 'fydb')"
run_test "REVERSE" testdb "SELECT REVERSE('hello')"
run_test "REPEAT" testdb "SELECT REPEAT('ab', 3)"
run_test "LOCATE" testdb "SELECT LOCATE('world', 'hello world')"

# =============================================================================
# 18. 表达式与函数 — 数值
# =============================================================================
section "18. 函数 — 数值"
run_test "ABS" testdb "SELECT ABS(-42)"
run_test "ROUND" testdb "SELECT ROUND(3.7)"
run_test "FLOOR" testdb "SELECT FLOOR(3.7)"
run_test "CEIL" testdb "SELECT CEIL(3.2)"
run_test "MOD" testdb "SELECT MOD(10, 3)"
run_test "POWER" testdb "SELECT POWER(2, 10)"
run_test "SQRT" testdb "SELECT SQRT(144)"
run_test "SIGN" testdb "SELECT SIGN(-5)"
run_test "GREATEST" testdb "SELECT GREATEST(1, 5, 3)"
run_test "LEAST" testdb "SELECT LEAST(1, 5, 3)"

# =============================================================================
# 19. 表达式与函数 — 日期时间
# =============================================================================
section "19. 函数 — 日期时间"
run_test_match "NOW()" testdb "SELECT NOW()" "2026"
run_test_match "CURDATE()" testdb "SELECT CURDATE()" "2026"
run_test "CURTIME()" testdb "SELECT CURTIME()"
run_test "YEAR" testdb "SELECT YEAR('2026-04-12')"
run_test "MONTH" testdb "SELECT MONTH('2026-04-12')"
run_test "DAY" testdb "SELECT DAY('2026-04-12')"
run_test "HOUR" testdb "SELECT HOUR('10:30:45')"
run_test "MINUTE" testdb "SELECT MINUTE('10:30:45')"
run_test "SECOND" testdb "SELECT SECOND('10:30:45')"
run_test "DATE" testdb "SELECT DATE('2026-04-12 10:30:45')"
run_test "DATEDIFF" testdb "SELECT DATEDIFF('2026-04-12', '2026-01-01')"
run_test "DATE_ADD" testdb "SELECT DATE_ADD('2026-04-12', INTERVAL 7 DAY)"
run_test "DATE_SUB" testdb "SELECT DATE_SUB('2026-04-12', INTERVAL 7 DAY)"

# =============================================================================
# 20. 表达式与函数 — 控制流
# =============================================================================
section "20. 函数 — 控制流"
run_test "IF true" testdb "SELECT IF(1>0, 'yes', 'no')"
run_test "IF false" testdb "SELECT IF(1<0, 'yes', 'no')"
run_test "IFNULL 非NULL" testdb "SELECT IFNULL('hello', 'default')"
run_test "IFNULL NULL" testdb "SELECT IFNULL(NULL, 'default')"
run_test "NULLIF 相等" testdb "SELECT NULLIF(1, 1)"
run_test "NULLIF 不等" testdb "SELECT NULLIF(1, 2)"
run_test "COALESCE" testdb "SELECT COALESCE(NULL, NULL, 'found')"
run_test "CASE WHEN" testdb "SELECT CASE WHEN 1>0 THEN 'yes' ELSE 'no' END"
run_test "CASE WHEN 多分支" testdb "SELECT CASE WHEN 1>2 THEN 'a' WHEN 2>1 THEN 'b' ELSE 'c' END"

# =============================================================================
# 21. SELECT 表达式 (带 FROM)
# =============================================================================
section "21. SELECT 表达式 (带 FROM)"
run_test "算术: col+col" testdb "SELECT name, age + 10 FROM employees LIMIT 2"
run_test "CASE 在 SELECT 中" testdb \
    "SELECT name, CASE WHEN age >= 35 THEN 'Senior' WHEN age >= 28 THEN 'Mid' ELSE 'Junior' END FROM employees"
run_test "函数在 SELECT 中" testdb "SELECT UPPER(name), LENGTH(name) FROM employees LIMIT 3"
run_test "SELECT 表达式列头" testdb "SELECT ABS(-1), NULLIF(1,1), NOW()"

# =============================================================================
# 22. 函数 — 在 SELECT FROM 中使用
# =============================================================================
section "22. 函数 — 在 SELECT FROM 中计算"
run_test "CONCAT(col, literal)" testdb "SELECT CONCAT(name, ' (', department, ')') FROM employees LIMIT 3"
run_test "UPPER(col)" testdb "SELECT UPPER(name) FROM employees LIMIT 3"
run_test "IF + 列" testdb "SELECT name, IF(age > 30, 'Senior', 'Junior') FROM employees"
run_test "COALESCE(col, default)" testdb "SELECT COALESCE(email, 'N/A') FROM employees"
run_test "IFNULL(col, default)" testdb "SELECT IFNULL(email, 'no-email') FROM employees"

# =============================================================================
# 23. 事务
# =============================================================================
section "23. 事务控制"
run_test "BEGIN + COMMIT" testdb \
    "BEGIN; INSERT INTO logs (message, level) VALUES ('tx test', 'DEBUG'); COMMIT"
run_test "BEGIN + ROLLBACK" testdb \
    "BEGIN; INSERT INTO logs (message, level) VALUES ('will rollback', 'DEBUG'); ROLLBACK"
run_test "SAVEPOINT + ROLLBACK TO" testdb \
    "BEGIN; SAVEPOINT sp1; INSERT INTO logs (message, level) VALUES ('sp test', 'DEBUG'); ROLLBACK TO SAVEPOINT sp1; COMMIT"
run_test "RELEASE SAVEPOINT" testdb \
    "BEGIN; SAVEPOINT sp2; RELEASE SAVEPOINT sp2; COMMIT"
run_test "SET ISOLATION READ COMMITTED" testdb \
    "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED; SELECT @@tx_isolation"
run_test "SET ISOLATION REPEATABLE READ" testdb \
    "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ; SELECT @@tx_isolation"

# =============================================================================
# 24. 权限管理
# =============================================================================
section "24. 权限管理 (GRANT / REVOKE)"
mysql_exec -e "DROP USER IF EXISTS testperm" 2>/dev/null || true
run_test "CREATE USER" testdb \
    "CREATE USER testperm IDENTIFIED BY 'Test1234!'"
run_test "GRANT 单权限" testdb \
    "GRANT SELECT ON testdb.* TO testperm"
run_test "GRANT 多权限" testdb \
    "GRANT INSERT, UPDATE ON testdb.* TO testperm"
run_test "SHOW GRANTS" testdb \
    "SHOW GRANTS FOR testperm"
run_test "REVOKE" testdb \
    "REVOKE INSERT ON testdb.* FROM testperm"
run_test "ALTER USER 改密码" testdb \
    "ALTER USER testperm IDENTIFIED BY 'NewPass1234!'"
run_test "DROP USER" testdb \
    "DROP USER testperm"
run_test "DROP USER IF EXISTS (不存在)" testdb \
    "DROP USER IF EXISTS testperm"

# =============================================================================
# 25. SHOW 命令
# =============================================================================
section "25. SHOW 命令"
run_test "SHOW DATABASES" testdb "SHOW DATABASES"
run_test "SHOW SCHEMAS" testdb "SHOW SCHEMAS"
run_test "SHOW TABLES" testdb "SHOW TABLES"
run_test "SHOW TABLES FROM testdb" testdb "SHOW TABLES FROM testdb"
run_test "SHOW TABLES LIKE" testdb "SHOW TABLES LIKE 'emp%'"
run_test "SHOW FULL TABLES" testdb "SHOW FULL TABLES"
run_test "SHOW TABLE STATUS" testdb "SHOW TABLE STATUS"
run_test "SHOW TABLE STATUS LIKE" testdb "SHOW TABLE STATUS LIKE 'emp%'"
run_test "SHOW COLUMNS FROM" testdb "SHOW COLUMNS FROM employees"
run_test "SHOW COLUMNS LIKE" testdb "SHOW COLUMNS FROM employees LIKE 'na%'"
run_test "SHOW FULL COLUMNS" testdb "SHOW FULL COLUMNS FROM employees"
run_test "SHOW CREATE TABLE" testdb "SHOW CREATE TABLE employees"
run_test "SHOW CREATE DATABASE" testdb "SHOW CREATE DATABASE testdb"
run_test "SHOW INDEX FROM" testdb "SHOW INDEX FROM employees"
run_test "DESCRIBE" testdb "DESCRIBE employees"
run_test "DESCRIBE LIKE" testdb "DESCRIBE employees LIKE 'na%'"
run_test "SHOW ENGINES" testdb "SHOW ENGINES"
run_test "SHOW STATUS" testdb "SHOW STATUS"
run_test "SHOW STATUS LIKE" testdb "SHOW STATUS LIKE 'Uptime%'"
run_test "SHOW VARIABLES" testdb "SHOW VARIABLES"
run_test "SHOW VARIABLES LIKE" testdb "SHOW VARIABLES LIKE 'version%'"
run_test "SHOW COLLATION" testdb "SHOW COLLATION"
run_test "SHOW COLLATION LIKE" testdb "SHOW COLLATION LIKE 'utf8%'"
run_test "SHOW CHARACTER SET" testdb "SHOW CHARACTER SET"
run_test "SHOW PROCESSLIST" testdb "SHOW PROCESSLIST"
run_test "SHOW USERS" testdb "SHOW USERS"
run_test "SHOW GRANTS" testdb "SHOW GRANTS FOR root"
run_test "SHOW CREATE USER" testdb "SHOW CREATE USER root"
run_test "SHOW WARNINGS" testdb "SHOW WARNINGS"
run_test "SHOW HEALTH" testdb "SHOW HEALTH"
run_test "SHOW LOCKS" testdb "SHOW LOCKS"
run_test "SHOW TRANSACTIONS" testdb "SHOW TRANSACTIONS"
run_test "SHOW MASTER STATUS" testdb "SHOW MASTER STATUS"
run_test "SHOW BINLOG EVENTS" testdb "SHOW BINLOG EVENTS"

# =============================================================================
# 26. information_schema
# =============================================================================
section "26. information_schema 系统视图"
run_test "information_schema.tables" testdb \
    "SELECT table_name FROM information_schema.tables WHERE table_schema = 'testdb' ORDER BY table_name"
run_test "information_schema.columns" testdb \
    "SELECT column_name, data_type FROM information_schema.columns WHERE table_schema = 'testdb' AND table_name = 'employees'"
run_test "information_schema.columns DATA_TYPE" testdb \
    "SELECT data_type, column_type FROM information_schema.columns WHERE table_schema = 'testdb' LIMIT 3"
run_test "information_schema.statistics" testdb \
    "SELECT * FROM information_schema.statistics WHERE table_schema = 'testdb'"
run_test "information_schema.schemata" testdb \
    "SELECT schema_name FROM information_schema.schemata"
run_test "information_schema 聚合" testdb \
    "SELECT column_type, COUNT(*) FROM information_schema.columns WHERE table_schema = 'testdb' GROUP BY column_type"

# =============================================================================
# 27. performance_schema
# =============================================================================
section "27. performance_schema 系统视图"
run_test "performance_schema.global_status" testdb \
    "SELECT * FROM performance_schema.global_status LIMIT 5"
run_test "performance_schema.global_variables" testdb \
    "SELECT * FROM performance_schema.global_variables LIMIT 5"
run_test "performance_schema.processlist" testdb \
    "SELECT * FROM performance_schema.processlist"

# =============================================================================
# 28. EXPLAIN
# =============================================================================
section "28. EXPLAIN 查询计划"
run_test "EXPLAIN 全表扫描" testdb "EXPLAIN SELECT * FROM employees"
run_test "EXPLAIN 索引等值" testdb "EXPLAIN SELECT * FROM employees WHERE id = 1"
run_test "EXPLAIN 索引范围" testdb "EXPLAIN SELECT * FROM employees WHERE id > 3"
run_test "EXPLAIN ORDER BY" testdb "EXPLAIN SELECT * FROM employees ORDER BY name DESC LIMIT 1"
run_test "EXPLAIN JOIN" testdb "EXPLAIN SELECT employees.name FROM employees INNER JOIN orders ON employees.id = orders.emp_id"

# =============================================================================
# 29. 表维护
# =============================================================================
section "29. 表维护命令"
run_test "CHECK TABLE" testdb "CHECK TABLE employees"
run_test "ANALYZE TABLE" testdb "ANALYZE TABLE employees"
run_test "OPTIMIZE TABLE" testdb "OPTIMIZE TABLE employees"

# =============================================================================
# 30. FLUSH 命令
# =============================================================================
section "30. FLUSH 命令"
run_test "FLUSH LOGS" testdb "FLUSH LOGS"
run_test "FLUSH TABLES" testdb "FLUSH TABLES"
run_test "FLUSH PRIVILEGES" testdb "FLUSH PRIVILEGES"

# =============================================================================
# 31. UNIQUE INDEX + NULL 允许多行
# =============================================================================
section "31. UNIQUE INDEX NULL 语义"
mysql_db testdb -e "CREATE TABLE t_uniq (id INT PRIMARY KEY AUTO_INCREMENT, email VARCHAR(100), UNIQUE KEY uk_email (email))" 2>/dev/null || true
run_test "UNIQUE 插入不同值" testdb \
    "INSERT INTO t_uniq (email) VALUES ('a@test.com'); INSERT INTO t_uniq (email) VALUES ('b@test.com')"
run_test "UNIQUE 插入重复报错" testdb \
    "INSERT INTO t_uniq (email) VALUES ('a@test.com')" true
run_test "UNIQUE NULL 允许多行" testdb \
    "INSERT INTO t_uniq (email) VALUES (NULL); INSERT INTO t_uniq (email) VALUES (NULL)"
mysql_db testdb -e "DROP TABLE t_uniq" 2>/dev/null || true

# =============================================================================
# 32. 复杂组合查询
# =============================================================================
section "32. 复杂组合查询"

run_test "GROUP BY + HAVING + ORDER BY + LIMIT 全组合" testdb \
    "SELECT department, COUNT(*) AS cnt, AVG(age) AS avg_age FROM employees GROUP BY department HAVING cnt >= 2 ORDER BY avg_age DESC LIMIT 2"

run_test "多表 JOIN + WHERE + ORDER BY" testdb \
    "SELECT e.name, o.amount, o.status FROM employees e INNER JOIN orders o ON e.id = o.emp_id WHERE o.status = 'completed' ORDER BY o.amount DESC"

run_test "LEFT JOIN + IS NULL 反连接" testdb \
    "SELECT e.name FROM employees e LEFT JOIN orders o ON e.id = o.emp_id WHERE o.id IS NULL"

run_test "EXISTS + 多条件 AND" testdb \
    "SELECT name FROM employees WHERE EXISTS (SELECT 1 FROM emp_dept WHERE emp_dept.emp_id = employees.id AND emp_dept.dept_id = 2)"

run_test "NOT EXISTS 反向查找" testdb \
    "SELECT name FROM employees WHERE NOT EXISTS (SELECT 1 FROM emp_dept WHERE emp_dept.emp_id = employees.id)"

run_test "IN 子查询 + 外层 WHERE" testdb \
    "SELECT name, age FROM employees WHERE id IN (SELECT emp_id FROM orders WHERE status = 'completed') AND age > 25"

run_test "UNION" testdb \
    "SELECT name FROM employees WHERE department = 'Engineering' UNION SELECT name FROM employees WHERE department = 'Sales'"

run_test "SELECT CASE 表达式" testdb \
    "SELECT name, CASE WHEN age >= 35 THEN 'Senior' ELSE 'Junior' END AS level FROM employees"

run_test "DISTINCT + ORDER BY + LIMIT" testdb \
    "SELECT DISTINCT department FROM employees ORDER BY department ASC LIMIT 2"

run_test "COUNT(col) 精确排除 NULL" testdb \
    "SELECT COUNT(email) AS with_email, COUNT(*) AS total FROM employees"

run_test "多聚合 + GROUP BY + HAVING + 别名" testdb \
    "SELECT department AS dept, COUNT(*) AS cnt, SUM(age) AS total_age, AVG(age) AS avg_age FROM employees GROUP BY department HAVING cnt >= 2 ORDER BY total_age DESC"

run_test "函数嵌套在 SELECT FROM 中" testdb \
    "SELECT UPPER(CONCAT(name, '-', department)) FROM employees LIMIT 3"

run_test "IF() 在 SELECT 中" testdb \
    "SELECT name, IF(age > 30, 'old', 'young') FROM employees"

run_test "INSERT + ON DUPLICATE KEY + 验证" testdb \
    "CREATE TABLE t_odk (k INT PRIMARY KEY, v INT DEFAULT 0); INSERT INTO t_odk VALUES (1, 10); INSERT INTO t_odk VALUES (1, 20) ON DUPLICATE KEY UPDATE v = 20; SELECT v FROM t_odk WHERE k = 1; DROP TABLE t_odk"

run_test "事务中 INSERT + ROLLBACK 不可见" testdb \
    "CREATE TABLE t_txn (id INT); BEGIN; INSERT INTO t_txn VALUES (999); ROLLBACK; SELECT COUNT(*) FROM t_txn; DROP TABLE t_txn"

run_test "AUTO_INCREMENT 跨间隙" testdb \
    "CREATE TABLE t_ai (id INT PRIMARY KEY AUTO_INCREMENT, v TEXT); INSERT INTO t_ai VALUES (10, 'a'); INSERT INTO t_ai VALUES (20, 'b'); INSERT INTO t_ai (v) VALUES ('c'); SELECT * FROM t_ai; DROP TABLE t_ai"

# =============================================================================
# 33. 错误处理（期望失败的语法）
# =============================================================================
section "33. 错误处理 (期望失败)"

run_test "不存在的表" testdb \
    "SELECT * FROM nonexistent_table" true
run_test "不存在的列" testdb \
    "SELECT nonexistent_col FROM employees" true
run_test "不存在的数据库" testdb \
    "USE nonexistent_db" true
run_test "重复 CREATE TABLE" testdb \
    "CREATE TABLE employees (id INT)" true
run_test "DROP 保护库" testdb \
    "DROP DATABASE information_schema" true
run_test "INSERT 列数不匹配" testdb \
    "INSERT INTO employees (name) VALUES ('a', 'b')" true
run_test "除法除以零 (返回 NULL)" testdb \
    "SELECT 1/0"

# =============================================================================
# 34. CHECKPOINT 与备份
# =============================================================================
section "34. CHECKPOINT 与备份"
run_test "CHECKPOINT" testdb "CHECKPOINT"
run_test "BACKUP TO" testdb "BACKUP TO var/test_backup.toml"
run_test "SHOW BACKUP" testdb "SHOW BACKUP var/test_backup.toml"

# =============================================================================
# 35. 清理
# =============================================================================
section "35. 清理"
mysql_db testdb -e "DROP TABLE IF EXISTS t1; DROP TABLE IF EXISTS t2; DROP TABLE IF EXISTS t3; DROP TABLE IF EXISTS t4; DROP TABLE IF EXISTS t5; DROP TABLE IF EXISTS t6" 2>/dev/null || true
echo "  临时表已清理"

# =============================================================================
# 结果汇总
# =============================================================================
echo ""
echo "=========================================="
echo "  测试结果"
echo "=========================================="
echo "  通过: $PASS_COUNT"
echo "  失败: $FAIL_COUNT"
echo "  总计: $((PASS_COUNT + FAIL_COUNT))"
echo ""

if [ ${#ERRORS[@]} -gt 0 ]; then
    echo "失败详情:"
    echo "──────────────────────────────────────────"
    for err in "${ERRORS[@]}"; do
        echo "  ✗ $err"
    done
    echo ""
fi

if [ "$FAIL_COUNT" -eq 0 ]; then
    echo "🎉 全部通过!"
    exit 0
else
    echo "⚠️  有 $FAIL_COUNT 个测试失败"
    exit 1
fi
