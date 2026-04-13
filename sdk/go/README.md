# FYDB Go SDK

FYDB Go SDK 第一版基于 `database/sql` 和 `go-sql-driver/mysql`。

最小示例：

```go
ctx := context.Background()
client, err := fydb.Open(ctx, fydb.Config{
    User:     "root",
    Password: "root",
    Database: "system",
})
if err != nil {
    panic(err)
}
defer client.Close()

rows, err := client.QueryRows(ctx, "SHOW DATABASES")
if err != nil {
    panic(err)
}
fmt.Println(rows)

engines, err := client.ShowEngines(ctx)
if err != nil {
    panic(err)
}
fmt.Println(engines)

if _, err := client.Checkpoint(ctx); err != nil {
    panic(err)
}
```
