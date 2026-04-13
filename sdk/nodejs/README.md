# FYDB Node.js SDK

FYDB Node.js SDK 第一版基于 `mysql2/promise`，直接复用 MySQL 协议驱动。

安装依赖：

```bash
cd sdk/nodejs
npm install
```

最小示例：

```js
import { FydbClient } from "./index.js";

const client = await FydbClient.connect({
  user: "root",
  password: "root",
  database: "system"
});

console.log(await client.query("SHOW DATABASES"));
console.log(await client.showEngines());
await client.checkpoint();
await client.close();
```
