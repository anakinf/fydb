# FYDB Java SDK

FYDB Java SDK 第一版基于 JDBC 和 `mysql-connector-j`，复用 MySQL 协议驱动。

构建与运行示例：

```bash
cd sdk/java
mvn -q compile exec:java -Dexec.mainClass=io.fydb.examples.BasicExample
```

最小示例：

```java
FydbConfig config = new FydbConfig()
    .setUser("root")
    .setPassword("root")
    .setDatabase("system");

try (FydbClient client = FydbClient.connect(config)) {
    System.out.println(client.query("SHOW DATABASES"));
    System.out.println(client.showEngines());
    client.checkpoint();
}
```
