use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use fydb_protocol::{
    ErrPacket, HandshakeResponse41, HandshakeV10, OkPacket, QueryResponse,
    encode_query_command, read_packet, read_query_response, write_packet,
};
use std::io::{self, Read, Write};
use tokio::net::TcpStream;

#[derive(Debug, Parser)]
#[command(name = "fydb", about = "FYDB command line interface")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Connect {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
    },
    AuthProbe {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        database: Option<String>,
    },
    Query {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        database: Option<String>,
        #[arg(long)]
        sql: Vec<String>,
    },
    Shell {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        database: Option<String>,
    },
    Status {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
    Variables {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
    Health {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
    Locks {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
    Transactions {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
    Processlist {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
    Grants {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
        #[arg(long)]
        target_user: Option<String>,
    },
    Kill {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
        #[arg(long)]
        connection_id: u64,
    },
    ShowCreateUser {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
        #[arg(long)]
        target_user: String,
    },
    Engines {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
    Describe {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "default")]
        database: String,
        #[arg(long)]
        table: String,
    },
    ShowCreateTable {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "default")]
        database: String,
        #[arg(long)]
        table: String,
    },
    ShowIndexes {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "default")]
        database: String,
        #[arg(long)]
        table: String,
    },
    ShowCreateDatabase {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
        #[arg(long)]
        target_database: String,
    },
    TableStatus {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "default")]
        database: String,
        #[arg(long)]
        target_database: Option<String>,
    },
    CheckTable {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "default")]
        database: String,
        #[arg(long)]
        table: String,
    },
    AnalyzeTable {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "default")]
        database: String,
        #[arg(long)]
        table: String,
    },
    OptimizeTable {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "default")]
        database: String,
        #[arg(long)]
        table: String,
    },
    Backup {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
        #[arg(long)]
        output: String,
    },
    InspectBackup {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
        #[arg(long)]
        input: String,
    },
    Restore {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
        #[arg(long)]
        input: String,
    },
    Checkpoint {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 3306)]
        port: u16,
        #[arg(long, default_value = "root")]
        user: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "system")]
        database: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Command::Connect { host, port } => connect(host, port).await?,
        Command::AuthProbe {
            host,
            port,
            user,
            password,
            database,
        } => auth_probe(host, port, user, password, database).await?,
        Command::Query {
            host,
            port,
            user,
            password,
            database,
            sql,
        } => query(host, port, user, password, database, sql).await?,
        Command::Shell {
            host,
            port,
            user,
            password,
            database,
        } => shell(host, port, user, password, database).await?,
        Command::Status {
            host,
            port,
            user,
            password,
            database,
        } => query(host, port, user, password, Some(database), vec!["SHOW STATUS".to_string()]).await?,
        Command::Variables {
            host,
            port,
            user,
            password,
            database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec!["SHOW VARIABLES".to_string()],
            )
            .await?
        }
        Command::Health {
            host,
            port,
            user,
            password,
            database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec!["SHOW HEALTH".to_string()],
            )
            .await?
        }
        Command::Locks {
            host,
            port,
            user,
            password,
            database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec!["SHOW LOCKS".to_string()],
            )
            .await?
        }
        Command::Transactions {
            host,
            port,
            user,
            password,
            database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec!["SHOW TRANSACTIONS".to_string()],
            )
            .await?
        }
        Command::Processlist {
            host,
            port,
            user,
            password,
            database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec!["SHOW PROCESSLIST".to_string()],
            )
            .await?
        }
        Command::Grants {
            host,
            port,
            user,
            password,
            database,
            target_user,
        } => {
            let sql = match target_user {
                Some(target_user) => format!("SHOW GRANTS FOR {target_user}"),
                None => "SHOW GRANTS".to_string(),
            };
            query(host, port, user, password, Some(database), vec![sql]).await?
        }
        Command::Kill {
            host,
            port,
            user,
            password,
            database,
            connection_id,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("KILL CONNECTION {connection_id}")],
            )
            .await?
        }
        Command::ShowCreateUser {
            host,
            port,
            user,
            password,
            database,
            target_user,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("SHOW CREATE USER {target_user}")],
            )
            .await?
        }
        Command::Engines {
            host,
            port,
            user,
            password,
            database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec!["SHOW ENGINES".to_string()],
            )
            .await?
        }
        Command::Describe {
            host,
            port,
            user,
            password,
            database,
            table,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("DESCRIBE {table}")],
            )
            .await?
        }
        Command::ShowCreateTable {
            host,
            port,
            user,
            password,
            database,
            table,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("SHOW CREATE TABLE {table}")],
            )
            .await?
        }
        Command::ShowIndexes {
            host,
            port,
            user,
            password,
            database,
            table,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("SHOW INDEX FROM {table}")],
            )
            .await?
        }
        Command::ShowCreateDatabase {
            host,
            port,
            user,
            password,
            database,
            target_database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("SHOW CREATE DATABASE {target_database}")],
            )
            .await?
        }
        Command::TableStatus {
            host,
            port,
            user,
            password,
            database,
            target_database,
        } => {
            let sql = match target_database {
                Some(target_database) => format!("SHOW TABLE STATUS FROM {target_database}"),
                None => "SHOW TABLE STATUS".to_string(),
            };
            query(host, port, user, password, Some(database), vec![sql]).await?
        }
        Command::CheckTable {
            host,
            port,
            user,
            password,
            database,
            table,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("CHECK TABLE {table}")],
            )
            .await?
        }
        Command::AnalyzeTable {
            host,
            port,
            user,
            password,
            database,
            table,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("ANALYZE TABLE {table}")],
            )
            .await?
        }
        Command::OptimizeTable {
            host,
            port,
            user,
            password,
            database,
            table,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("OPTIMIZE TABLE {table}")],
            )
            .await?
        }
        Command::Backup {
            host,
            port,
            user,
            password,
            database,
            output,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("BACKUP TO '{}'", escape_sql_literal(&output))],
            )
            .await?
        }
        Command::InspectBackup {
            host,
            port,
            user,
            password,
            database,
            input,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("SHOW BACKUP '{}'", escape_sql_literal(&input))],
            )
            .await?
        }
        Command::Restore {
            host,
            port,
            user,
            password,
            database,
            input,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec![format!("RESTORE FROM '{}'", escape_sql_literal(&input))],
            )
            .await?
        }
        Command::Checkpoint {
            host,
            port,
            user,
            password,
            database,
        } => {
            query(
                host,
                port,
                user,
                password,
                Some(database),
                vec!["CHECKPOINT".to_string()],
            )
            .await?
        }
    }

    Ok(())
}

async fn connect(host: String, port: u16) -> Result<()> {
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr)
        .await
        .with_context(|| format!("failed to connect to {addr}"))?;

    let packet = read_packet(&mut stream).await?;
    let handshake = HandshakeV10::decode(&packet.payload)?;

    println!("server: {}", handshake.server_version);
    println!("address: {addr}");
    println!("protocol_version: {}", handshake.protocol_version);
    println!("connection_id: {}", handshake.connection_id);
    println!("auth_plugin: {}", handshake.auth_plugin_name);
    println!("character_set: {}", handshake.character_set);
    println!("capabilities: {}", handshake.capability_flags.names().join(", "));

    Ok(())
}

async fn auth_probe(
    host: String,
    port: u16,
    user: String,
    password: Option<String>,
    database: Option<String>,
) -> Result<()> {
    let (mut stream, handshake) = connect_and_auth(host, port, user, password, database).await?;
    let packet = read_packet(&mut stream).await?;
    println!("server: {}", handshake.server_version);

    match packet.payload.first().copied() {
        Some(0x00) => {
            let ok = OkPacket::decode(&packet.payload)?;
            println!("auth_result: ok");
            println!("info: {}", ok.info);
        }
        Some(0xff) => {
            let err = ErrPacket::decode(&packet.payload)?;
            println!("auth_result: error");
            println!("code: {}", err.code);
            println!("sql_state: {}", err.sql_state);
            println!("message: {}", err.message);
        }
        _ => anyhow::bail!("unexpected auth response packet"),
    }

    Ok(())
}

async fn query(
    host: String,
    port: u16,
    user: String,
    password: Option<String>,
    database: Option<String>,
    sql: Vec<String>,
) -> Result<()> {
    let sql = if sql.is_empty() {
        read_sql_statements_from_stdin()?
    } else {
        sql
    };
    if sql.is_empty() {
        anyhow::bail!("no SQL provided; pass --sql, pipe a script to stdin, or use `fydb shell`");
    }

    let (mut stream, handshake) = connect_and_expect_ok(host, port, user, password, database).await?;
    println!("server: {}", handshake.server_version);

    for (index, statement) in sql.iter().enumerate() {
        if sql.len() > 1 {
            println!("statement_{}: {}", index + 1, statement);
        }
        let _ = execute_statement(&mut stream, statement).await?;
    }

    Ok(())
}

async fn shell(
    host: String,
    port: u16,
    user: String,
    password: Option<String>,
    database: Option<String>,
) -> Result<()> {
    let (mut stream, handshake) =
        connect_and_expect_ok(host.clone(), port, user.clone(), password, database.clone()).await?;
    let mut current_database = database;
    let mut pending = String::new();

    println!("server: {}", handshake.server_version);
    println!("connected: {}:{} as {}", host, port, user);
    println!("shell: enter SQL terminated by ';', or type exit/quit/\\q");

    loop {
        print!("{}", shell_prompt(&current_database, pending.is_empty()));
        io::stdout().flush().context("failed to flush prompt")?;

        let mut line = String::new();
        let bytes_read = io::stdin()
            .read_line(&mut line)
            .context("failed to read shell input")?;

        if bytes_read == 0 {
            if pending.trim().is_empty() {
                println!();
                break;
            }

            let statement = pending.trim().to_string();
            pending.clear();
            if !statement.is_empty() {
                let _ = execute_shell_statement(&mut stream, &statement).await?;
            }
            println!();
            break;
        }

        let trimmed = line.trim();
        if pending.trim().is_empty() {
            if trimmed.is_empty() {
                continue;
            }
            if is_shell_exit_command(trimmed) {
                break;
            }
            if is_shell_help_command(trimmed) {
                print_shell_help();
                continue;
            }
        }

        pending.push_str(&line);
        let (statements, remainder) = extract_complete_statements(&pending);
        pending = remainder;

        for statement in statements {
            if let Some(database) = execute_shell_statement(&mut stream, &statement).await? {
                current_database = Some(database);
            }
        }
    }

    Ok(())
}

async fn execute_shell_statement(
    stream: &mut TcpStream,
    statement: &str,
) -> Result<Option<String>> {
    let statement = statement.trim();
    if statement.is_empty() {
        return Ok(None);
    }

    let succeeded = execute_statement(stream, statement).await?;
    Ok(succeeded.then(|| parse_use_database(statement)).flatten())
}

async fn execute_statement(stream: &mut TcpStream, statement: &str) -> Result<bool> {
    let payload = encode_query_command(statement);
    write_packet(stream, 0, &payload).await?;

    match read_query_response(stream).await? {
        QueryResponse::Ok(ok) => {
            println!("query_result: ok");
            println!("affected_rows: {}", ok.affected_rows);
            println!("info: {}", ok.info);
            Ok(true)
        }
        QueryResponse::Err(err) => {
            println!("query_result: error");
            println!("code: {}", err.code);
            println!("sql_state: {}", err.sql_state);
            println!("message: {}", err.message);
            Ok(false)
        }
        QueryResponse::Resultset(resultset) => {
            print_resultset(&resultset);
            Ok(true)
        }
    }
}

async fn connect_and_auth(
    host: String,
    port: u16,
    user: String,
    password: Option<String>,
    database: Option<String>,
) -> Result<(TcpStream, HandshakeV10)> {
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr)
        .await
        .with_context(|| format!("failed to connect to {addr}"))?;

    let handshake_packet = read_packet(&mut stream).await?;
    let handshake = HandshakeV10::decode(&handshake_packet.payload)?;
    let password = password.unwrap_or_else(|| user.clone());
    let response = HandshakeResponse41::bootstrap(
        user,
        password,
        database,
        &handshake.auth_plugin_data,
    );
    write_packet(&mut stream, 1, &response.encode()).await?;

    Ok((stream, handshake))
}

async fn connect_and_expect_ok(
    host: String,
    port: u16,
    user: String,
    password: Option<String>,
    database: Option<String>,
) -> Result<(TcpStream, HandshakeV10)> {
    let (mut stream, handshake) = connect_and_auth(host, port, user, password, database).await?;
    let packet = read_packet(&mut stream).await?;

    match packet.payload.first().copied() {
        Some(0x00) => {
            let _ok = OkPacket::decode(&packet.payload)?;
            Ok((stream, handshake))
        }
        Some(0xff) => {
            let err = ErrPacket::decode(&packet.payload)?;
            anyhow::bail!("authentication failed: {} ({})", err.message, err.code);
        }
        _ => anyhow::bail!("unexpected auth response packet"),
    }
}

fn print_resultset(resultset: &fydb_protocol::TextResultset) {
    let headers: Vec<String> = resultset.columns.iter().map(|column| column.name.clone()).collect();
    let mut widths: Vec<usize> = headers.iter().map(|header| header.len()).collect();

    for row in &resultset.rows {
        for (index, value) in row.iter().enumerate() {
            let value_len = value.as_deref().unwrap_or("NULL").len();
            if value_len > widths[index] {
                widths[index] = value_len;
            }
        }
    }

    println!("{}", format_row(&headers, &widths));
    println!("{}", format_separator(&widths));
    for row in &resultset.rows {
        let cells: Vec<String> = row
            .iter()
            .map(|value| value.clone().unwrap_or_else(|| "NULL".to_string()))
            .collect();
        println!("{}", format_row(&cells, &widths));
    }
    println!("rows: {}", resultset.rows.len());
}

fn format_row(cells: &[String], widths: &[usize]) -> String {
    let formatted: Vec<String> = cells
        .iter()
        .zip(widths)
        .map(|(cell, width)| format!("{cell:width$}", width = *width))
        .collect();
    format!("| {} |", formatted.join(" | "))
}

fn format_separator(widths: &[usize]) -> String {
    let segments: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
    format!("+-{}-+", segments.join("-+-"))
}

fn escape_sql_literal(input: &str) -> String {
    input.replace('\'', "''")
}

fn shell_prompt(database: &Option<String>, primary: bool) -> String {
    let prompt = match database {
        Some(database) if !database.trim().is_empty() => format!("fydb({database})"),
        _ => "fydb".to_string(),
    };
    if primary {
        format!("{prompt}> ")
    } else {
        format!("{prompt}* ")
    }
}

fn is_shell_exit_command(input: &str) -> bool {
    matches!(input.trim(), "exit" | "quit" | "\\q")
}

fn is_shell_help_command(input: &str) -> bool {
    matches!(input.trim(), "help" | "\\h")
}

fn print_shell_help() {
    println!("meta_commands:");
    println!("  help, \\h    show this help");
    println!("  exit, quit, \\q");
    println!("sql:");
    println!("  terminate statements with ';'");
}

fn extract_complete_statements(input: &str) -> (Vec<String>, String) {
    let mut statements = Vec::new();
    let mut single_quoted = false;
    let mut start = 0_usize;

    for (index, ch) in input.char_indices() {
        if ch == '\'' {
            single_quoted = !single_quoted;
            continue;
        }

        if ch == ';' && !single_quoted {
            let statement = input[start..index].trim();
            if !statement.is_empty() {
                statements.push(statement.to_string());
            }
            start = index + ch.len_utf8();
        }
    }

    (statements, input[start..].to_string())
}

fn parse_use_database(statement: &str) -> Option<String> {
    let statement = statement.trim().trim_end_matches(';').trim();
    let Some(rest) = statement.strip_prefix("USE ").or_else(|| statement.strip_prefix("use ")) else {
        return None;
    };
    let database = rest.trim();
    if database.is_empty() || database.contains(char::is_whitespace) {
        return None;
    }
    Some(strip_identifier_quotes(database))
}

fn strip_identifier_quotes(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'`' && bytes[trimmed.len() - 1] == b'`')
            || (bytes[0] == b'"' && bytes[trimmed.len() - 1] == b'"')
        {
            return trimmed[1..trimmed.len() - 1].to_string();
        }
    }
    trimmed.to_string()
}

fn read_sql_statements_from_stdin() -> Result<Vec<String>> {
    let mut buffer = String::new();
    io::stdin()
        .read_to_string(&mut buffer)
        .context("failed to read SQL from stdin")?;
    let (mut statements, remainder) = extract_complete_statements(&buffer);
    let tail = remainder.trim();
    if !tail.is_empty() {
        statements.push(tail.to_string());
    }
    Ok(statements)
}

#[cfg(test)]
mod tests {
    use super::{
        extract_complete_statements, is_shell_exit_command, parse_use_database, shell_prompt,
    };

    #[test]
    fn extract_complete_statements_handles_quotes_and_remainder() {
        let (statements, remainder) = extract_complete_statements(
            "SELECT 'a;b';\nUSE `demo`;\nSELECT 1",
        );
        assert_eq!(statements, vec!["SELECT 'a;b'", "USE `demo`"]);
        assert_eq!(remainder, "\nSELECT 1");
    }

    #[test]
    fn parse_use_database_supports_identifier_quotes() {
        assert_eq!(parse_use_database("USE analytics;"), Some("analytics".to_string()));
        assert_eq!(parse_use_database("USE `archive`;"), Some("archive".to_string()));
        assert_eq!(parse_use_database("SELECT 1"), None);
    }

    #[test]
    fn shell_meta_commands_and_prompt_work() {
        assert!(is_shell_exit_command("exit"));
        assert!(is_shell_exit_command("\\q"));
        assert_eq!(shell_prompt(&Some("default".to_string()), true), "fydb(default)> ");
        assert_eq!(shell_prompt(&None, false), "fydb* ");
    }

    #[test]
    fn extract_complete_statements_can_drive_stdin_batch_mode() {
        let (mut statements, remainder) = extract_complete_statements("SELECT 1;SELECT 2;\nSELECT 3");
        let tail = remainder.trim();
        if !tail.is_empty() {
            statements.push(tail.to_string());
        }
        assert_eq!(statements, vec!["SELECT 1", "SELECT 2", "SELECT 3"]);
    }
}
