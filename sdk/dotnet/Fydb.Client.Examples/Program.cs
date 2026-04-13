using Fydb.Client;

var options = new FydbConnectionOptions
{
    User = "root",
    Password = "root",
    Database = "system"
};

await using var client = await FydbClient.ConnectAsync(options);
var databases = await client.QueryAsync("SHOW DATABASES");
Console.WriteLine(databases.Count);
var engines = await client.ShowEnginesAsync();
Console.WriteLine(engines.Count);
await client.CheckpointAsync();
