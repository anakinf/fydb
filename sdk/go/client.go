package fydb

import (
	"context"
	"database/sql"
	"fmt"
	"strings"

	_ "github.com/go-sql-driver/mysql"
)

type Config struct {
	Host     string
	Port     int
	User     string
	Password string
	Database string
}

type Client struct {
	db *sql.DB
}

func quoteLiteral(value string) string {
	return "'" + strings.ReplaceAll(strings.ReplaceAll(value, "\\", "\\\\"), "'", "''") + "'"
}

func (c Config) normalized() Config {
	if c.Host == "" {
		c.Host = "127.0.0.1"
	}
	if c.Port == 0 {
		c.Port = 3306
	}
	if c.User == "" {
		c.User = "root"
	}
	if c.Password == "" {
		c.Password = c.User
	}
	if c.Database == "" {
		c.Database = "system"
	}
	return c
}

func (c Config) DSN() string {
	cfg := c.normalized()
	return fmt.Sprintf("%s:%s@tcp(%s:%d)/%s", cfg.User, cfg.Password, cfg.Host, cfg.Port, cfg.Database)
}

func Open(ctx context.Context, cfg Config) (*Client, error) {
	db, err := sql.Open("mysql", cfg.DSN())
	if err != nil {
		return nil, err
	}
	if err := db.PingContext(ctx); err != nil {
		_ = db.Close()
		return nil, err
	}
	return &Client{db: db}, nil
}

func (c *Client) Close() error {
	return c.db.Close()
}

func (c *Client) Exec(ctx context.Context, sqlText string, args ...any) (sql.Result, error) {
	return c.db.ExecContext(ctx, sqlText, args...)
}

func (c *Client) QueryRows(ctx context.Context, sqlText string, args ...any) ([]map[string]any, error) {
	rows, err := c.db.QueryContext(ctx, sqlText, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	columns, err := rows.Columns()
	if err != nil {
		return nil, err
	}

	var result []map[string]any
	for rows.Next() {
		values := make([]any, len(columns))
		dest := make([]any, len(columns))
		for i := range values {
			dest[i] = &values[i]
		}
		if err := rows.Scan(dest...); err != nil {
			return nil, err
		}

		row := make(map[string]any, len(columns))
		for i, column := range columns {
			switch value := values[i].(type) {
			case []byte:
				row[column] = string(value)
			default:
				row[column] = value
			}
		}
		result = append(result, row)
	}

	return result, rows.Err()
}

func (c *Client) ScalarString(ctx context.Context, sqlText string, args ...any) (string, error) {
	rows, err := c.QueryRows(ctx, sqlText, args...)
	if err != nil {
		return "", err
	}
	if len(rows) == 0 {
		return "", sql.ErrNoRows
	}
	for _, value := range rows[0] {
		if value == nil {
			return "", nil
		}
		return fmt.Sprint(value), nil
	}
	return "", sql.ErrNoRows
}

func (c *Client) Transaction(ctx context.Context, fn func(*sql.Tx) error) error {
	tx, err := c.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	if err := fn(tx); err != nil {
		_ = tx.Rollback()
		return err
	}
	return tx.Commit()
}

func (c *Client) ShowStatus(ctx context.Context) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW STATUS")
}

func (c *Client) ShowVariables(ctx context.Context) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW VARIABLES")
}

func (c *Client) ShowHealth(ctx context.Context) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW HEALTH")
}

func (c *Client) ShowLocks(ctx context.Context) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW LOCKS")
}

func (c *Client) ShowTransactions(ctx context.Context) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW TRANSACTIONS")
}

func (c *Client) ShowProcesslist(ctx context.Context) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW PROCESSLIST")
}

func (c *Client) ShowEngines(ctx context.Context) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW ENGINES")
}

func (c *Client) ShowTableStatus(ctx context.Context, database string) ([]map[string]any, error) {
	if strings.TrimSpace(database) == "" {
		return c.QueryRows(ctx, "SHOW TABLE STATUS")
	}
	return c.QueryRows(ctx, "SHOW TABLE STATUS FROM "+database)
}

func (c *Client) ShowGrants(ctx context.Context, user string) ([]map[string]any, error) {
	if strings.TrimSpace(user) == "" {
		return c.QueryRows(ctx, "SHOW GRANTS")
	}
	return c.QueryRows(ctx, "SHOW GRANTS FOR "+user)
}

func (c *Client) ShowCreateUser(ctx context.Context, user string) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW CREATE USER "+user)
}

func (c *Client) Checkpoint(ctx context.Context) (sql.Result, error) {
	return c.Exec(ctx, "CHECKPOINT")
}

func (c *Client) CheckTable(ctx context.Context, table string) (sql.Result, error) {
	return c.Exec(ctx, "CHECK TABLE "+table)
}

func (c *Client) AnalyzeTable(ctx context.Context, table string) (sql.Result, error) {
	return c.Exec(ctx, "ANALYZE TABLE "+table)
}

func (c *Client) OptimizeTable(ctx context.Context, table string) (sql.Result, error) {
	return c.Exec(ctx, "OPTIMIZE TABLE "+table)
}

func (c *Client) Backup(ctx context.Context, path string) (sql.Result, error) {
	return c.Exec(ctx, "BACKUP TO "+quoteLiteral(path))
}

func (c *Client) InspectBackup(ctx context.Context, path string) ([]map[string]any, error) {
	return c.QueryRows(ctx, "SHOW BACKUP "+quoteLiteral(path))
}

func (c *Client) Restore(ctx context.Context, path string) (sql.Result, error) {
	return c.Exec(ctx, "RESTORE FROM "+quoteLiteral(path))
}
