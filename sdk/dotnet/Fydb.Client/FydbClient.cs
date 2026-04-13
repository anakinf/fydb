using MySqlConnector;

namespace Fydb.Client;

public sealed class FydbClient : IAsyncDisposable
{
    private readonly MySqlConnection _connection;

    private FydbClient(MySqlConnection connection)
    {
        _connection = connection;
    }

    public static async Task<FydbClient> ConnectAsync(FydbConnectionOptions options, CancellationToken cancellationToken = default)
    {
        var builder = new MySqlConnectionStringBuilder
        {
            Server = options.Host,
            Port = (uint)options.Port,
            UserID = options.User,
            Password = options.ResolvedPassword,
            Database = options.Database
        };

        var connection = new MySqlConnection(builder.ConnectionString);
        await connection.OpenAsync(cancellationToken);
        return new FydbClient(connection);
    }

    public async ValueTask DisposeAsync()
    {
        await _connection.DisposeAsync();
    }

    public async Task<List<Dictionary<string, object?>>> QueryAsync(
        string sql,
        IReadOnlyList<MySqlParameter>? parameters = null,
        CancellationToken cancellationToken = default)
    {
        await using var command = CreateCommand(sql, parameters);
        await using var reader = await command.ExecuteReaderAsync(cancellationToken);
        var rows = new List<Dictionary<string, object?>>();
        while (await reader.ReadAsync(cancellationToken))
        {
            var row = new Dictionary<string, object?>(reader.FieldCount, StringComparer.OrdinalIgnoreCase);
            for (var index = 0; index < reader.FieldCount; index++)
            {
                row[reader.GetName(index)] = await reader.IsDBNullAsync(index, cancellationToken)
                    ? null
                    : reader.GetValue(index);
            }
            rows.Add(row);
        }

        return rows;
    }

    public async Task<int> ExecuteAsync(
        string sql,
        IReadOnlyList<MySqlParameter>? parameters = null,
        CancellationToken cancellationToken = default)
    {
        await using var command = CreateCommand(sql, parameters);
        return await command.ExecuteNonQueryAsync(cancellationToken);
    }

    public async Task<object?> ScalarAsync(
        string sql,
        IReadOnlyList<MySqlParameter>? parameters = null,
        CancellationToken cancellationToken = default)
    {
        await using var command = CreateCommand(sql, parameters);
        return await command.ExecuteScalarAsync(cancellationToken);
    }

    public Task<List<Dictionary<string, object?>>> ShowStatusAsync(CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW STATUS", cancellationToken: cancellationToken);

    public Task<List<Dictionary<string, object?>>> ShowVariablesAsync(CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW VARIABLES", cancellationToken: cancellationToken);

    public Task<List<Dictionary<string, object?>>> ShowHealthAsync(CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW HEALTH", cancellationToken: cancellationToken);

    public Task<List<Dictionary<string, object?>>> ShowLocksAsync(CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW LOCKS", cancellationToken: cancellationToken);

    public Task<List<Dictionary<string, object?>>> ShowTransactionsAsync(CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW TRANSACTIONS", cancellationToken: cancellationToken);

    public Task<List<Dictionary<string, object?>>> ShowProcesslistAsync(CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW PROCESSLIST", cancellationToken: cancellationToken);

    public Task<List<Dictionary<string, object?>>> ShowEnginesAsync(CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW ENGINES", cancellationToken: cancellationToken);

    public Task<int> CheckpointAsync(CancellationToken cancellationToken = default) =>
        ExecuteAsync("CHECKPOINT", cancellationToken: cancellationToken);

    public Task<int> CheckTableAsync(string table, CancellationToken cancellationToken = default) =>
        ExecuteAsync("CHECK TABLE " + table, cancellationToken: cancellationToken);

    public Task<int> AnalyzeTableAsync(string table, CancellationToken cancellationToken = default) =>
        ExecuteAsync("ANALYZE TABLE " + table, cancellationToken: cancellationToken);

    public Task<int> OptimizeTableAsync(string table, CancellationToken cancellationToken = default) =>
        ExecuteAsync("OPTIMIZE TABLE " + table, cancellationToken: cancellationToken);

    public Task<int> BackupAsync(string path, CancellationToken cancellationToken = default) =>
        ExecuteAsync("BACKUP TO " + QuoteLiteral(path), cancellationToken: cancellationToken);

    public Task<List<Dictionary<string, object?>>> InspectBackupAsync(string path, CancellationToken cancellationToken = default) =>
        QueryAsync("SHOW BACKUP " + QuoteLiteral(path), cancellationToken: cancellationToken);

    public Task<int> RestoreAsync(string path, CancellationToken cancellationToken = default) =>
        ExecuteAsync("RESTORE FROM " + QuoteLiteral(path), cancellationToken: cancellationToken);

    private MySqlCommand CreateCommand(string sql, IReadOnlyList<MySqlParameter>? parameters)
    {
        var command = _connection.CreateCommand();
        command.CommandText = sql;
        if (parameters is not null)
        {
            command.Parameters.AddRange(parameters.ToArray());
        }
        return command;
    }

    private static string QuoteLiteral(string value)
    {
        return "'" + value.Replace("\\", "\\\\").Replace("'", "''") + "'";
    }
}
