namespace Fydb.Client;

public sealed class FydbConnectionOptions
{
    public string Host { get; init; } = "127.0.0.1";
    public int Port { get; init; } = 3306;
    public string User { get; init; } = "root";
    public string? Password { get; init; }
    public string Database { get; init; } = "system";

    public string ResolvedPassword => Password ?? User;
}
