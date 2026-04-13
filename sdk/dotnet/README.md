# FYDB .NET SDK

FYDB .NET SDK 第一版基于 `MySqlConnector`，复用 MySQL 协议驱动。

最小示例：

```csharp
var options = new FydbConnectionOptions
{
    User = "root",
    Password = "root",
    Database = "system"
};

await using var client = await FydbClient.ConnectAsync(options);
Console.WriteLine(await client.QueryAsync("SHOW DATABASES"));
Console.WriteLine(await client.ShowEnginesAsync());
await client.CheckpointAsync();
```

如果本机已安装 .NET SDK，可在 `sdk/dotnet/Fydb.Client.Examples` 下直接运行：

```bash
dotnet run --project sdk/dotnet/Fydb.Client.Examples
```
