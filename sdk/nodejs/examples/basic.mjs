import { FydbClient } from "../index.js";

const client = await FydbClient.connect({
  user: "root",
  password: "root",
  database: "system"
});

console.log(await client.query("SHOW DATABASES"));
console.log(await client.showStatus());

await client.close();
