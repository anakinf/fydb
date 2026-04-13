import mysql from "mysql2/promise";

function quoteLiteral(value) {
  return `'${String(value).replace(/\\/g, "\\\\").replace(/'/g, "''")}'`;
}

export class FydbClient {
  constructor(connection) {
    this.connection = connection;
  }

  static async connect(options = {}) {
    const connection = await mysql.createConnection({
      host: options.host ?? "127.0.0.1",
      port: options.port ?? 3306,
      user: options.user ?? "root",
      password: options.password ?? options.user ?? "root",
      database: options.database ?? "system"
    });
    return new FydbClient(connection);
  }

  async close() {
    await this.connection.end();
  }

  async query(sql, params = []) {
    const [rows] = await this.connection.query(sql, params);
    return rows;
  }

  async execute(sql, params = []) {
    const [result] = await this.connection.execute(sql, params);
    return result.affectedRows ?? 0;
  }

  async scalar(sql, params = []) {
    const rows = await this.query(sql, params);
    if (!Array.isArray(rows) || rows.length === 0) {
      return null;
    }
    return Object.values(rows[0])[0] ?? null;
  }

  async transaction(fn) {
    await this.query("BEGIN");
    try {
      const result = await fn(this);
      await this.connection.commit();
      return result;
    } catch (error) {
      await this.connection.rollback();
      throw error;
    }
  }

  async showStatus() {
    return this.query("SHOW STATUS");
  }

  async showVariables() {
    return this.query("SHOW VARIABLES");
  }

  async showHealth() {
    return this.query("SHOW HEALTH");
  }

  async showLocks() {
    return this.query("SHOW LOCKS");
  }

  async showTransactions() {
    return this.query("SHOW TRANSACTIONS");
  }

  async showProcesslist() {
    return this.query("SHOW PROCESSLIST");
  }

  async showEngines() {
    return this.query("SHOW ENGINES");
  }

  async showTableStatus(database = null) {
    return database === null
      ? this.query("SHOW TABLE STATUS")
      : this.query(`SHOW TABLE STATUS FROM ${database}`);
  }

  async showGrants(user = null) {
    return user === null ? this.query("SHOW GRANTS") : this.query(`SHOW GRANTS FOR ${user}`);
  }

  async showCreateUser(user) {
    return this.query(`SHOW CREATE USER ${user}`);
  }

  async kill(connectionId) {
    return this.execute(`KILL CONNECTION ${connectionId}`);
  }

  async checkpoint() {
    return this.execute("CHECKPOINT");
  }

  async checkTable(table) {
    return this.execute(`CHECK TABLE ${table}`);
  }

  async analyzeTable(table) {
    return this.execute(`ANALYZE TABLE ${table}`);
  }

  async optimizeTable(table) {
    return this.execute(`OPTIMIZE TABLE ${table}`);
  }

  async backup(path) {
    return this.execute(`BACKUP TO ${quoteLiteral(path)}`);
  }

  async inspectBackup(path) {
    return this.query(`SHOW BACKUP ${quoteLiteral(path)}`);
  }

  async restore(path) {
    return this.execute(`RESTORE FROM ${quoteLiteral(path)}`);
  }
}
