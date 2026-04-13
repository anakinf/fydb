package io.fydb.examples;

import io.fydb.FydbClient;
import io.fydb.FydbConfig;

public final class BasicExample {
    private BasicExample() {
    }

    public static void main(String[] args) throws Exception {
        FydbConfig config = new FydbConfig()
            .setUser("root")
            .setPassword("root")
            .setDatabase("system");

        try (FydbClient client = FydbClient.connect(config)) {
            System.out.println(client.query("SHOW DATABASES"));
            System.out.println(client.showEngines());
            client.checkpoint();
        }
    }
}
