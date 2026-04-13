package io.fydb;

public final class FydbConfig {
    private String host = "127.0.0.1";
    private int port = 3306;
    private String user = "root";
    private String password;
    private String database = "system";

    public String host() {
        return host;
    }

    public FydbConfig setHost(String host) {
        this.host = host;
        return this;
    }

    public int port() {
        return port;
    }

    public FydbConfig setPort(int port) {
        this.port = port;
        return this;
    }

    public String user() {
        return user;
    }

    public FydbConfig setUser(String user) {
        this.user = user;
        return this;
    }

    public String password() {
        return password == null ? user : password;
    }

    public FydbConfig setPassword(String password) {
        this.password = password;
        return this;
    }

    public String database() {
        return database;
    }

    public FydbConfig setDatabase(String database) {
        this.database = database;
        return this;
    }

    public String jdbcUrl() {
        return "jdbc:mysql://" + host + ":" + port + "/" + database;
    }
}
