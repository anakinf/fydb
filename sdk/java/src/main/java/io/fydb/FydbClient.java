package io.fydb;

import java.sql.Connection;
import java.sql.DriverManager;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.ResultSetMetaData;
import java.sql.SQLException;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class FydbClient implements AutoCloseable {
    private final Connection connection;

    private FydbClient(Connection connection) {
        this.connection = connection;
    }

    public static FydbClient connect(FydbConfig config) throws SQLException {
        Connection connection = DriverManager.getConnection(
            config.jdbcUrl(),
            config.user(),
            config.password()
        );
        return new FydbClient(connection);
    }

    @Override
    public void close() throws SQLException {
        connection.close();
    }

    public List<Map<String, Object>> query(String sql, Object... params) throws SQLException {
        try (PreparedStatement statement = connection.prepareStatement(sql)) {
            bind(statement, params);
            try (ResultSet resultSet = statement.executeQuery()) {
                return readRows(resultSet);
            }
        }
    }

    public long execute(String sql, Object... params) throws SQLException {
        try (PreparedStatement statement = connection.prepareStatement(sql)) {
            bind(statement, params);
            statement.executeUpdate();
            return statement.getLargeUpdateCount();
        }
    }

    public Object scalar(String sql, Object... params) throws SQLException {
        List<Map<String, Object>> rows = query(sql, params);
        if (rows.isEmpty()) {
            return null;
        }
        return rows.get(0).values().stream().findFirst().orElse(null);
    }

    public <T> T transaction(TransactionCallback<T> callback) throws SQLException {
        boolean previousAutoCommit = connection.getAutoCommit();
        connection.setAutoCommit(false);
        try {
            T result = callback.execute(this);
            connection.commit();
            return result;
        } catch (SQLException | RuntimeException error) {
            connection.rollback();
            throw error;
        } finally {
            connection.setAutoCommit(previousAutoCommit);
        }
    }

    public List<Map<String, Object>> showStatus() throws SQLException {
        return query("SHOW STATUS");
    }

    public List<Map<String, Object>> showVariables() throws SQLException {
        return query("SHOW VARIABLES");
    }

    public List<Map<String, Object>> showHealth() throws SQLException {
        return query("SHOW HEALTH");
    }

    public List<Map<String, Object>> showLocks() throws SQLException {
        return query("SHOW LOCKS");
    }

    public List<Map<String, Object>> showTransactions() throws SQLException {
        return query("SHOW TRANSACTIONS");
    }

    public List<Map<String, Object>> showProcesslist() throws SQLException {
        return query("SHOW PROCESSLIST");
    }

    public List<Map<String, Object>> showEngines() throws SQLException {
        return query("SHOW ENGINES");
    }

    public List<Map<String, Object>> showTableStatus(String database) throws SQLException {
        if (database == null || database.isBlank()) {
            return query("SHOW TABLE STATUS");
        }
        return query("SHOW TABLE STATUS FROM " + database);
    }

    public List<Map<String, Object>> showGrants(String user) throws SQLException {
        if (user == null || user.isBlank()) {
            return query("SHOW GRANTS");
        }
        return query("SHOW GRANTS FOR " + user);
    }

    public List<Map<String, Object>> showCreateUser(String user) throws SQLException {
        return query("SHOW CREATE USER " + user);
    }

    public long kill(long connectionId) throws SQLException {
        return execute("KILL CONNECTION " + connectionId);
    }

    public long checkpoint() throws SQLException {
        return execute("CHECKPOINT");
    }

    public long checkTable(String table) throws SQLException {
        return execute("CHECK TABLE " + table);
    }

    public long analyzeTable(String table) throws SQLException {
        return execute("ANALYZE TABLE " + table);
    }

    public long optimizeTable(String table) throws SQLException {
        return execute("OPTIMIZE TABLE " + table);
    }

    public long backup(String path) throws SQLException {
        return execute("BACKUP TO " + quoteLiteral(path));
    }

    public List<Map<String, Object>> inspectBackup(String path) throws SQLException {
        return query("SHOW BACKUP " + quoteLiteral(path));
    }

    public long restore(String path) throws SQLException {
        return execute("RESTORE FROM " + quoteLiteral(path));
    }

    private static void bind(PreparedStatement statement, Object... params) throws SQLException {
        for (int index = 0; index < params.length; index++) {
            statement.setObject(index + 1, params[index]);
        }
    }

    private static List<Map<String, Object>> readRows(ResultSet resultSet) throws SQLException {
        List<Map<String, Object>> rows = new ArrayList<>();
        ResultSetMetaData metadata = resultSet.getMetaData();
        int columnCount = metadata.getColumnCount();
        while (resultSet.next()) {
            Map<String, Object> row = new LinkedHashMap<>();
            for (int index = 1; index <= columnCount; index++) {
                row.put(metadata.getColumnLabel(index), resultSet.getObject(index));
            }
            rows.add(row);
        }
        return rows;
    }

    private static String quoteLiteral(String value) {
        return "'" + value.replace("\\", "\\\\").replace("'", "''") + "'";
    }

    @FunctionalInterface
    public interface TransactionCallback<T> {
        T execute(FydbClient client) throws SQLException;
    }
}
