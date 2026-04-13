use anyhow::{Context, Result};
use fydb_protocol::{
    ErrPacket, HandshakeResponse41, HandshakeV10, OkPacket, QueryResponse, encode_query_command,
    read_packet, read_query_response, write_packet,
};
use std::time::Instant;
use tokio::net::TcpStream;

const TARGET_BYTES: usize = 2 * 1024 * 1024 * 1024;
const PAYLOAD_BYTES: usize = 256 * 1024;
const ROWS: usize = TARGET_BYTES / PAYLOAD_BYTES;
const BATCH_SIZE: usize = 8;

#[tokio::main]
async fn main() -> Result<()> {
    let host = std::env::var("FYDB_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("FYDB_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(3417);
    let user = std::env::var("FYDB_USER").unwrap_or_else(|_| "root".to_string());
    let password = std::env::var("FYDB_PASSWORD").unwrap_or_else(|_| user.clone());
    let database = std::env::var("FYDB_DATABASE").unwrap_or_else(|_| "default".to_string());

    let (mut stream, handshake) =
        connect_and_expect_ok(host, port, user, password, Some(database.clone())).await?;
    println!("server: {}", handshake.server_version);
    println!(
        "target_bytes={} payload_bytes={} rows={} batch_size={}",
        TARGET_BYTES, PAYLOAD_BYTES, ROWS, BATCH_SIZE
    );

    exec_ok(&mut stream, "DROP TABLE IF EXISTS stress_users").await?;
    exec_ok(
        &mut stream,
        "CREATE TABLE stress_users (id INT PRIMARY KEY, shard INT NOT NULL, payload TEXT, note TEXT DEFAULT 'bulk')",
    )
    .await?;

    let payload = "x".repeat(PAYLOAD_BYTES);
    let start = Instant::now();
    let mut inserted_rows = 0usize;

    for batch_index in 0..(ROWS / BATCH_SIZE) {
        let mut sql = String::with_capacity((PAYLOAD_BYTES + 64) * BATCH_SIZE);
        sql.push_str("INSERT INTO stress_users (id, shard, payload) VALUES ");
        for offset in 0..BATCH_SIZE {
            if offset > 0 {
                sql.push_str(", ");
            }
            let row_id = batch_index * BATCH_SIZE + offset + 1;
            let shard = row_id % 16;
            sql.push('(');
            sql.push_str(&row_id.to_string());
            sql.push_str(", ");
            sql.push_str(&shard.to_string());
            sql.push_str(", '");
            sql.push_str(&payload);
            sql.push_str("')");
        }
        exec_ok(&mut stream, &sql).await?;
        inserted_rows += BATCH_SIZE;
        if inserted_rows.is_multiple_of(512) {
            let inserted_bytes = inserted_rows * PAYLOAD_BYTES;
            println!(
                "progress: rows={} bytes={} elapsed_s={:.2}",
                inserted_rows,
                inserted_bytes,
                start.elapsed().as_secs_f64()
            );
        }
    }

    let load_elapsed = start.elapsed();
    println!(
        "load_complete: rows={} logical_bytes={} elapsed_s={:.2}",
        inserted_rows,
        inserted_rows * PAYLOAD_BYTES,
        load_elapsed.as_secs_f64()
    );

    println!("syntax_checks:start");
    print_result("COUNT(*)", exec_query(&mut stream, "SELECT COUNT(*) FROM stress_users").await?)?;
    print_result(
        "COUNT WHERE",
        exec_query(
            &mut stream,
            "SELECT COUNT(*) FROM stress_users WHERE shard = 1",
        )
        .await?,
    )?;
    print_result(
        "MIN/MAX",
        exec_query(
            &mut stream,
            "SELECT MIN(id), MAX(id) FROM stress_users WHERE shard >= 0",
        )
        .await?,
    )?;
    print_result(
        "ORDER BY LIMIT",
        exec_query(
            &mut stream,
            "SELECT id, shard FROM stress_users ORDER BY id DESC LIMIT 3",
        )
        .await?,
    )?;
    print_result(
        "EXPLAIN",
        exec_query(
            &mut stream,
            "EXPLAIN SELECT id, shard FROM stress_users WHERE id >= 8000 ORDER BY id DESC LIMIT 3",
        )
        .await?,
    )?;
    exec_ok(
        &mut stream,
        "UPDATE stress_users SET note = 'updated' WHERE shard = 3 LIMIT 5",
    )
    .await?;
    exec_ok(
        &mut stream,
        "DELETE FROM stress_users WHERE shard = 15 LIMIT 2",
    )
    .await?;
    exec_ok(&mut stream, "BEGIN").await?;
    exec_ok(
        &mut stream,
        "INSERT INTO stress_users (id, shard, payload, note) VALUES (3000001, 1, 'txn', 'rollback')",
    )
    .await?;
    exec_ok(&mut stream, "ROLLBACK").await?;
    print_result(
        "SHOW TABLE STATUS",
        exec_query(&mut stream, "SHOW TABLE STATUS LIKE 'stress_%'").await?,
    )?;
    print_result(
        "SHOW COLUMNS",
        exec_query(&mut stream, "SHOW COLUMNS FROM stress_users LIKE 'pa%'").await?,
    )?;
    print_result(
        "DESCRIBE",
        exec_query(&mut stream, "DESCRIBE stress_users LIKE 'no%'").await?,
    )?;
    print_result(
        "SHOW STATUS",
        exec_query(&mut stream, "SHOW STATUS LIKE 'Total_%'").await?,
    )?;
    print_result(
        "SHOW VARIABLES",
        exec_query(&mut stream, "SHOW VARIABLES LIKE 'max_connections'").await?,
    )?;
    print_result(
        "CHECK TABLE",
        exec_query(&mut stream, "CHECK TABLE stress_users").await?,
    )?;
    print_result(
        "ANALYZE TABLE",
        exec_query(&mut stream, "ANALYZE TABLE stress_users").await?,
    )?;

    Ok(())
}

async fn connect_and_expect_ok(
    host: String,
    port: u16,
    user: String,
    password: String,
    database: Option<String>,
) -> Result<(TcpStream, HandshakeV10)> {
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr)
        .await
        .with_context(|| format!("failed to connect to {addr}"))?;

    let handshake_packet = read_packet(&mut stream).await?;
    let handshake = HandshakeV10::decode(&handshake_packet.payload)?;
    let response =
        HandshakeResponse41::bootstrap(user, password, database, &handshake.auth_plugin_data);
    write_packet(&mut stream, 1, &response.encode()).await?;

    let packet = read_packet(&mut stream).await?;
    match packet.payload.first().copied() {
        Some(0x00) => {
            let _ = OkPacket::decode(&packet.payload)?;
            Ok((stream, handshake))
        }
        Some(0xff) => {
            let err = ErrPacket::decode(&packet.payload)?;
            anyhow::bail!("authentication failed: {} ({})", err.message, err.code);
        }
        _ => anyhow::bail!("unexpected auth response packet"),
    }
}

async fn exec_ok(stream: &mut TcpStream, sql: &str) -> Result<()> {
    let payload = encode_query_command(sql);
    write_packet(stream, 0, &payload).await?;
    match read_query_response(stream).await? {
        QueryResponse::Ok(_) => Ok(()),
        QueryResponse::Err(err) => anyhow::bail!(
            "statement failed: code={} state={} message={} sql={}",
            err.code,
            err.sql_state,
            err.message,
            summarize_sql(sql)
        ),
        QueryResponse::Resultset(resultset) => anyhow::bail!(
            "expected OK, got resultset with {} rows for sql={}",
            resultset.rows.len(),
            summarize_sql(sql)
        ),
    }
}

async fn exec_query(stream: &mut TcpStream, sql: &str) -> Result<fydb_protocol::TextResultset> {
    let payload = encode_query_command(sql);
    write_packet(stream, 0, &payload).await?;
    match read_query_response(stream).await? {
        QueryResponse::Resultset(resultset) => Ok(resultset),
        QueryResponse::Err(err) => anyhow::bail!(
            "query failed: code={} state={} message={} sql={}",
            err.code,
            err.sql_state,
            err.message,
            summarize_sql(sql)
        ),
        QueryResponse::Ok(ok) => anyhow::bail!(
            "expected resultset, got ok affected_rows={} sql={}",
            ok.affected_rows,
            summarize_sql(sql)
        ),
    }
}

fn summarize_sql(sql: &str) -> String {
    let trimmed = sql.trim();
    if trimmed.len() <= 160 {
        trimmed.to_string()
    } else {
        format!("{}...<{} bytes>", &trimmed[..160], trimmed.len())
    }
}

fn print_result(label: &str, resultset: fydb_protocol::TextResultset) -> Result<()> {
    println!("result:{label}");
    let headers: Vec<&str> = resultset.columns.iter().map(|column| column.name.as_str()).collect();
    println!("columns={}", headers.join(","));
    for row in resultset.rows.iter().take(5) {
        let values: Vec<&str> = row.iter().map(|value| value.as_deref().unwrap_or("NULL")).collect();
        println!("row={}", values.join("|"));
    }
    println!("rows={}", resultset.rows.len());
    Ok(())
}
