mod auth;
mod binlog;
mod catalog_store;
mod data_store;
mod engine;
mod metrics;
mod protocol_error;
mod redo_log;
mod security;
mod undo_log;

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::{Duration, Instant}};

use anyhow::Result;
use clap::Parser;
use fydb_common::ServerConfig;
use fydb_protocol::{
    Command, HandshakeResponse41, HandshakeV10, OkPacket, decode_command, encode_binlog_event_packet,
    encode_binlog_heartbeat_packet, encode_err_packet,
    encode_stmt_prepare_ok, read_packet, write_packet,
};
use fydb_session::{ConnectionPhase, SessionState};
use fydb_storage::normalize_mysql_native_password_verifier;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::{
    engine::{ExecutionOutcome, ServerState, execute_query, redact_sql_literals, session_status_flags},
    protocol_error::ProtocolError,
    security::AuditAction,
};

#[derive(Debug, Parser)]
#[command(name = "fydb-server", about = "FYDB bootstrap server process")]
struct Args {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    bind: Option<String>,
    #[arg(long)]
    port: Option<u16>,
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();

    let args = Args::parse();
    let mut config = if let Some(path) = args.config {
        ServerConfig::load_from_path(path)?
    } else {
        ServerConfig::default()
    };
    config.apply_overrides(args.bind, args.port);

    // Initialize timezone from config (must happen before ServerState::bootstrap
    // so that catalog timestamps use the configured timezone).
    if let Some(offset) = fydb_storage::parse_timezone_offset(&config.default_time_zone) {
        fydb_storage::set_timezone_offset(offset);
        info!(
            time_zone = %config.default_time_zone,
            offset_name = %fydb_storage::timezone_name(),
            "timezone configured"
        );
    } else {
        warn!(
            time_zone = %config.default_time_zone,
            "invalid default_time_zone in config, using default +08:00 (CST)"
        );
    }

    let tls_acceptor: Option<TlsAcceptor> = if config.tls_enabled {
        Some(build_tls_acceptor(&config)?)
    } else {
        None
    };

    let addr = config.server_addr()?;
    let connect_timeout = Duration::from_millis(config.connect_timeout_ms());
    let idle_timeout = Duration::from_millis(config.idle_timeout_ms());
    let bootstrap_root_password_verifier = std::env::var("FYDB_BOOTSTRAP_ROOT_PASSWORD_HASH")
        .ok()
        .map(|verifier| normalize_mysql_native_password_verifier(&verifier))
        .or_else(|| {
            std::env::var("FYDB_BOOTSTRAP_ROOT_PASSWORD")
                .ok()
                .map(|password| normalize_mysql_native_password_verifier(&password))
        });
    let listener = TcpListener::bind(addr).await?;
    let state = ServerState::bootstrap(
        config.catalog_snapshot_path(),
        config.redo_log_path(),
        config.undo_log_path(),
        config.backup_root_path(),
        config.data_dir(),
        config.checkpoint_after_transactions(),
        config.lock_wait_timeout_ms(),
        config.slow_query_threshold_ms(),
        config.max_connections(),
        bootstrap_root_password_verifier,
    )?;
    let server_version = Arc::new(config.server_version.clone());
    let tls_acceptor = tls_acceptor.map(Arc::new);
    info!(%addr, server_version = %config.server_version, tls = tls_acceptor.is_some(), "fydb bootstrap server listening");

    // Background checkpoint worker: runs every 60 seconds.
    {
        let checkpoint_state = state.clone();
        tokio::spawn(async move {
            let interval = tokio::time::Duration::from_secs(60);
            loop {
                tokio::time::sleep(interval).await;
                match checkpoint_state.checkpoint_catalog() {
                    Ok(txn_id) => {
                        tracing::debug!(txn_id, "background checkpoint completed");
                    }
                    Err(error) => {
                        tracing::warn!(error = %error.message, "background checkpoint failed");
                    }
                }
            }
        });
    }

    loop {
        let (stream, peer) = listener.accept().await?;
        if state.max_connections() > 0
            && state.total_connection_count() >= state.max_connections()
        {
            warn!(%peer, max_connections = state.max_connections(), "rejecting connection: max_connections reached");
            let error = ProtocolError::new(1040, "08004", "Too many connections");
            let mut rejected = stream;
            let err_pkt = encode_err_packet(error.code, &error.sql_state, &error.message);
            let _ = write_packet(&mut rejected, 0, &err_pkt).await;
            continue;
        }
        state.increment_pending_connections();
        let server_version = Arc::clone(&server_version);
        let state = state.clone();
        let tls_acceptor = tls_acceptor.clone();
        tokio::spawn(async move {
            let result = if let Some(acceptor) = tls_acceptor {
                match acceptor.accept(stream).await {
                    Ok(tls_stream) => {
                        handle_client(tls_stream, peer, &server_version, state.clone(), connect_timeout, idle_timeout).await
                    }
                    Err(error) => {
                        warn!(%peer, error = %error, "TLS handshake failed");
                        Ok(())
                    }
                }
            } else {
                handle_client(stream, peer, &server_version, state.clone(), connect_timeout, idle_timeout).await
            };
            if let Err(error) = result {
                warn!(%peer, error = %error, "connection handling failed");
            }
            state.decrement_pending_connections();
        });
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn build_tls_acceptor(config: &ServerConfig) -> Result<TlsAcceptor> {
    use rustls_pemfile::{certs, pkcs8_private_keys};
    use std::io::BufReader;
    use tokio_rustls::rustls;

    if config.tls_cert_path.is_empty() || config.tls_key_path.is_empty() {
        anyhow::bail!("tls_enabled=true but tls_cert_path or tls_key_path is empty");
    }

    let cert_file = std::fs::File::open(&config.tls_cert_path)
        .map_err(|e| anyhow::anyhow!("failed to open TLS cert file '{}': {}", config.tls_cert_path, e))?;
    let key_file = std::fs::File::open(&config.tls_key_path)
        .map_err(|e| anyhow::anyhow!("failed to open TLS key file '{}': {}", config.tls_key_path, e))?;

    let certs_chain: Vec<rustls::pki_types::CertificateDer<'static>> =
        certs(&mut BufReader::new(cert_file)).collect::<std::result::Result<Vec<_>, _>>()?;
    if certs_chain.is_empty() {
        anyhow::bail!("no certificates found in {}", config.tls_cert_path);
    }

    let mut keys: Vec<rustls::pki_types::PrivateKeyDer<'static>> =
        pkcs8_private_keys(&mut BufReader::new(key_file))
            .map(|k| k.map(rustls::pki_types::PrivateKeyDer::from))
            .collect::<std::result::Result<Vec<_>, _>>()?;
    if keys.is_empty() {
        anyhow::bail!("no private keys found in {}", config.tls_key_path);
    }

    let tls_config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs_chain, keys.remove(0))
        .map_err(|e| anyhow::anyhow!("failed to build TLS config: {}", e))?;

    Ok(TlsAcceptor::from(Arc::new(tls_config)))
}

async fn handle_client<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    peer: SocketAddr,
    server_version: &str,
    state: ServerState,
    connect_timeout: Duration,
    idle_timeout: Duration,
) -> Result<()> {
    let handshake = HandshakeV10::new(server_version);
    let connection_id = handshake.connection_id;
    let mut session = SessionState::new(connection_id);

    write_packet(&mut stream, 0, &handshake.encode()).await?;
    info!(%peer, connection_id, "handshake sent");

    match tokio::time::timeout(connect_timeout, read_packet(&mut stream)).await {
        Ok(Ok(packet)) => {
            let auth_seq = packet.sequence_id.wrapping_add(1);
            match HandshakeResponse41::decode(&packet.payload) {
                Ok(login) => {
                    info!(
                        %peer,
                        connection_id,
                        sequence_id = packet.sequence_id,
                        payload_len = packet.payload.len(),
                        user = %login.username,
                        database = login.database.as_deref().unwrap_or(""),
                        plugin = login.auth_plugin_name.as_deref().unwrap_or(""),
                        "received login packet"
                    );
                    let auth_result = {
                        let catalog = state.catalog.read();
                        state
                            .auth
                            .authenticate(&login, &catalog, &handshake.auth_plugin_data)
                    };
                    match auth_result {
                        Ok(authenticated) => {
                            session.mark_ready(authenticated.username, authenticated.schema);
                            let shutdown_rx = state.register_live_session(&session, "Sleep");
                            state.metrics.connections_total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            state.metrics.active_connections.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            state.audit_log.record_simple(session.session_id, session.authenticated_user.as_deref().unwrap_or(""), &peer.ip().to_string(), AuditAction::Connect, true, "");
                            let mut ok = OkPacket::new("FYDB bootstrap login accepted");
                            ok.status_flags = session_status_flags(&session);
                            write_packet(&mut stream, auth_seq, &ok.encode()).await?;
                            info!(%peer, connection_id, "bootstrap auth accepted");
                            command_loop(stream, peer, session, state.clone(), shutdown_rx, idle_timeout).await?;
                            state.metrics.active_connections.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        Err(error) => {
                            state.metrics.auth_failures.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            state.audit_log.record_simple(session.session_id, &login.username, &peer.ip().to_string(), AuditAction::Connect, false, "auth rejected");
                            send_err_packet(&mut stream, auth_seq, &error).await?;
                            session.phase = ConnectionPhase::Closed;
                            info!(%peer, connection_id, ?session.phase, "bootstrap auth rejected");
                        }
                    }
                }
                Err(error) => {
                    warn!(
                        %peer,
                        connection_id,
                        sequence_id = packet.sequence_id,
                        error = %error,
                        "received undecodable login packet"
                    );
                    let error = ProtocolError::new(1045, "28000", "Malformed authentication packet");
                    send_err_packet(&mut stream, auth_seq, &error).await?;
                }
            }
        }
        Ok(Err(error)) => {
            warn!(%peer, connection_id, error = %error, "failed to read login packet");
        }
        Err(_) => {
            info!(%peer, connection_id, "client disconnected before sending login packet");
        }
    }

    Ok(())
}

async fn command_loop<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    peer: SocketAddr,
    mut session: SessionState,
    state: ServerState,
    mut shutdown_rx: watch::Receiver<bool>,
    idle_timeout: Duration,
) -> Result<()> {
    let result = async {
        loop {
            let packet = match tokio::select! {
                changed = shutdown_rx.changed() => {
                    match changed {
                        Ok(()) if *shutdown_rx.borrow() => {
                            session.phase = ConnectionPhase::Closed;
                            info!(%peer, connection_id = session.connection_id, "connection terminated by KILL");
                            break Ok(());
                        }
                        Ok(()) => continue,
                        Err(_) => break Ok(()),
                    }
                }
                packet = tokio::time::timeout(idle_timeout, read_packet(&mut stream)) => {
                    match packet {
                        Ok(pkt) => pkt,
                        Err(_) => {
                            info!(%peer, connection_id = session.connection_id, "idle timeout: closing connection");
                            session.phase = ConnectionPhase::Closed;
                            break Ok(());
                        }
                    }
                },
            } {
                Ok(packet) => packet,
                Err(error) => {
                    if matches!(error, fydb_common::FydbError::Io(ref io) if io.kind() == std::io::ErrorKind::UnexpectedEof)
                    {
                        info!(%peer, connection_id = session.connection_id, "client disconnected");
                        break Ok(());
                    }
                    break Err(error.into());
                }
            };

            let response_seq = packet.sequence_id.wrapping_add(1);
            match decode_command(&packet.payload) {
                Ok(Command::Quit) => {
                    session.phase = ConnectionPhase::Closed;
                    state.remove_live_session(session.session_id);
                    info!(%peer, connection_id = session.connection_id, "client requested quit");
                    break Ok(());
                }
                Ok(Command::Ping) => {
                    state.update_live_session(&session, "Ping");
                    let mut ok = OkPacket::new("pong");
                    ok.status_flags = session_status_flags(&session);
                    write_packet(&mut stream, response_seq, &ok.encode()).await?;
                    if *shutdown_rx.borrow() {
                        session.phase = ConnectionPhase::Closed;
                        info!(%peer, connection_id = session.connection_id, "connection terminated by KILL");
                        break Ok(());
                    }
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::InitDb(db)) => {
                    state.update_live_session(&session, "Init DB");
                    let sql = format!("USE {}", db);
                    match execute_query(&state, &mut session, &sql) {
                        Ok(ExecutionOutcome::Ok(ok)) => {
                            write_packet(&mut stream, response_seq, &ok.encode()).await?;
                        }
                        Ok(ExecutionOutcome::Resultset(_)) => {
                            let mut ok = OkPacket::new(format!("schema changed to '{}'", db));
                            ok.status_flags = session_status_flags(&session);
                            write_packet(&mut stream, response_seq, &ok.encode()).await?;
                        }
                        Err(error) => {
                            send_err_packet(&mut stream, response_seq, &error).await?;
                        }
                    }
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::FieldList { table }) => {
                    state.update_live_session(&session, "Field List");
                    let sql = format!("SHOW COLUMNS FROM {}", table);
                    match execute_query(&state, &mut session, &sql) {
                        Ok(ExecutionOutcome::Resultset(resultset)) => {
                            let packets = resultset.encode_packets(session_status_flags(&session));
                            write_packets(&mut stream, response_seq, &packets).await?;
                        }
                        Ok(ExecutionOutcome::Ok(ok)) => {
                            write_packet(&mut stream, response_seq, &ok.encode()).await?;
                        }
                        Err(error) => {
                            send_err_packet(&mut stream, response_seq, &error).await?;
                        }
                    }
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::Statistics) => {
                    state.update_live_session(&session, "Statistics");
                    let uptime = state.uptime_seconds();
                    let threads = state.live_session_count();
                    let questions = state.total_queries();
                    let slow = state.slow_query_count();
                    let qps = if uptime > 0 { questions as f64 / uptime as f64 } else { 0.0 };
                    let stats = format!(
                        "Uptime: {}  Threads: {}  Questions: {}  Slow queries: {}  Opens: 0  Open tables: 0  Queries per second avg: {:.3}",
                        uptime, threads, questions, slow, qps
                    );
                    write_packet(&mut stream, response_seq, stats.as_bytes()).await?;
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::ResetConnection) => {
                    state.update_live_session(&session, "Reset");
                    if session.in_transaction {
                        state.abort_session(session.session_id);
                        session.finish_transaction();
                    }
                    let mut ok = OkPacket::new("connection reset");
                    ok.status_flags = session_status_flags(&session);
                    write_packet(&mut stream, response_seq, &ok.encode()).await?;
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::Query(sql)) => {
                    state.update_live_session(&session, "Query");
                    info!(
                        %peer,
                        connection_id = session.connection_id,
                        schema = session.current_schema.as_deref().unwrap_or(""),
                        sql = %sanitize_sql_for_log(&sql),
                        "executing query"
                    );
                    let query_start = Instant::now();
                    match execute_query(&state, &mut session, &sql) {
                        Ok(ExecutionOutcome::Ok(ok)) => {
                            write_packet(&mut stream, response_seq, &ok.encode()).await?;
                        }
                        Ok(ExecutionOutcome::Resultset(resultset)) => {
                            let packets = resultset.encode_packets(session_status_flags(&session));
                            write_packets(&mut stream, response_seq, &packets).await?;
                        }
                        Err(error) => {
                            send_err_packet(&mut stream, response_seq, &error).await?;
                        }
                    }
                    state.record_query(query_start.elapsed(), &sql);
                    if *shutdown_rx.borrow() {
                        session.phase = ConnectionPhase::Closed;
                        info!(%peer, connection_id = session.connection_id, "connection terminated by KILL");
                        break Ok(());
                    }
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::StmtPrepare(sql)) => {
                    state.update_live_session(&session, "Prepare");
                    info!(
                        %peer,
                        connection_id = session.connection_id,
                        sql = %sanitize_sql_for_log(&sql),
                        "preparing statement"
                    );
                    let stmt_id = session.prepare_statement(sql);
                    let param_count = session.get_prepared_statement_entry(stmt_id)
                        .map(|e| e.param_count)
                        .unwrap_or(0);
                    let packets = encode_stmt_prepare_ok(stmt_id, 0, param_count, &[], session_status_flags(&session));
                    write_packets(&mut stream, response_seq, &packets).await?;
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::StmtExecute { statement_id, params }) => {
                    state.update_live_session(&session, "Execute");
                    if let Some(entry) = session.get_prepared_statement_entry(statement_id).cloned() {
                        let sql = if entry.param_count > 0 && !params.is_empty() {
                            let decoded = fydb_protocol::decode_binary_params(&params, entry.param_count);
                            fydb_protocol::substitute_params(&entry.sql, &decoded)
                        } else {
                            entry.sql.clone()
                        };
                        info!(
                            %peer,
                            connection_id = session.connection_id,
                            statement_id,
                            sql = %sanitize_sql_for_log(&sql),
                            "executing prepared statement"
                        );
                        let query_start = Instant::now();
                        match execute_query(&state, &mut session, &sql) {
                            Ok(ExecutionOutcome::Ok(ok)) => {
                                write_packet(&mut stream, response_seq, &ok.encode()).await?;
                            }
                            Ok(ExecutionOutcome::Resultset(resultset)) => {
                                let packets = resultset.encode_binary_packets(session_status_flags(&session));
                                write_packets(&mut stream, response_seq, &packets).await?;
                            }
                            Err(error) => {
                                send_err_packet(&mut stream, response_seq, &error).await?;
                            }
                        }
                        state.record_query(query_start.elapsed(), &sql);
                    } else {
                        let error = ProtocolError::new(1243, "HY000", format!("Unknown prepared statement handler ({}) given to EXECUTE", statement_id));
                        send_err_packet(&mut stream, response_seq, &error).await?;
                    }
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::StmtClose { statement_id }) => {
                    session.close_prepared_statement(statement_id);
                    // No response needed for COM_STMT_CLOSE per MySQL protocol
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::StmtReset { statement_id }) => {
                    if session.reset_prepared_statement(statement_id) {
                        let mut ok = OkPacket::new("statement reset");
                        ok.status_flags = session_status_flags(&session);
                        write_packet(&mut stream, response_seq, &ok.encode()).await?;
                    } else {
                        let error = ProtocolError::new(1243, "HY000", format!("Unknown prepared statement handler ({}) given to RESET", statement_id));
                        send_err_packet(&mut stream, response_seq, &error).await?;
                    }
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::SetOption { option: _ }) => {
                    // COM_SET_OPTION: 0 = MULTI_STATEMENTS_ON, 1 = MULTI_STATEMENTS_OFF
                    let mut ok = OkPacket::new("option set");
                    ok.status_flags = session_status_flags(&session);
                    write_packet(&mut stream, response_seq, &ok.encode()).await?;
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::RegisterSlave { server_id }) => {
                    state.update_live_session(&session, "Register Slave");
                    info!(%peer, connection_id = session.connection_id, server_id, "slave registered");
                    let mut ok = OkPacket::new("slave registered");
                    ok.status_flags = session_status_flags(&session);
                    write_packet(&mut stream, response_seq, &ok.encode()).await?;
                    state.update_live_session(&session, "Sleep");
                }
                Ok(Command::BinlogDump { position, flags, server_id, filename: _ }) => {
                    state.update_live_session(&session, "Binlog Dump");
                    info!(
                        %peer,
                        connection_id = session.connection_id,
                        server_id,
                        position,
                        flags,
                        "starting binlog dump"
                    );

                    // Phase 1: Send existing events from the requested position.
                    let existing = state.binlog.read_events_from(position as u64)
                        .unwrap_or_default();
                    let mut seq = response_seq;
                    for event in &existing {
                        let pkt = encode_binlog_event_packet(
                            event.position,
                            event.timestamp,
                            &event.gtid,
                            &event.statement,
                        );
                        write_packet(&mut stream, seq, &pkt).await?;
                        seq = seq.wrapping_add(1);
                    }

                    // Phase 2: Stream live events via broadcast channel.
                    let non_block = flags & 0x01 != 0; // BINLOG_DUMP_NON_BLOCK
                    if non_block {
                        // Non-blocking: send EOF after existing events.
                        let eof = fydb_protocol::EofPacket { warnings: 0, status_flags: fydb_protocol::StatusFlags::empty() };
                        write_packet(&mut stream, seq, &eof.encode()).await?;
                        state.update_live_session(&session, "Sleep");
                    } else {
                        // Blocking: subscribe and stream indefinitely.
                        let mut rx = state.binlog.subscribe();
                        let heartbeat_interval = tokio::time::Duration::from_secs(30);
                        loop {
                            tokio::select! {
                                changed = shutdown_rx.changed() => {
                                    match changed {
                                        Ok(()) if *shutdown_rx.borrow() => {
                                            session.phase = ConnectionPhase::Closed;
                                            info!(%peer, connection_id = session.connection_id, "binlog dump terminated by KILL");
                                            break;
                                        }
                                        Ok(()) => continue,
                                        Err(_) => break,
                                    }
                                }
                                event = rx.recv() => {
                                    match event {
                                        Ok(ev) => {
                                            let pkt = encode_binlog_event_packet(
                                                ev.position,
                                                ev.timestamp,
                                                &ev.gtid,
                                                &ev.statement,
                                            );
                                            if write_packet(&mut stream, seq, &pkt).await.is_err() {
                                                info!(%peer, connection_id = session.connection_id, "binlog dump: client disconnected");
                                                break;
                                            }
                                            seq = seq.wrapping_add(1);
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                            warn!(%peer, connection_id = session.connection_id, lagged = n, "binlog dump: receiver lagged, events lost");
                                            continue;
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                            break;
                                        }
                                    }
                                }
                                _ = tokio::time::sleep(heartbeat_interval) => {
                                    let hb = encode_binlog_heartbeat_packet(state.binlog.position());
                                    if write_packet(&mut stream, seq, &hb).await.is_err() {
                                        break;
                                    }
                                    seq = seq.wrapping_add(1);
                                }
                            }
                        }
                        // After binlog dump loop ends, exit the command loop.
                        break Ok(());
                    }
                }
                Ok(Command::Unsupported { code, .. }) => {
                    state.update_live_session(&session, "Command");
                    let error = ProtocolError::new(1047, "08S01", format!("unsupported command byte: 0x{code:02x}"));
                    send_err_packet(&mut stream, response_seq, &error).await?;
                    if *shutdown_rx.borrow() {
                        session.phase = ConnectionPhase::Closed;
                        info!(%peer, connection_id = session.connection_id, "connection terminated by KILL");
                        break Ok(());
                    }
                    state.update_live_session(&session, "Sleep");
                }
                Err(error) => {
                    state.update_live_session(&session, "Command");
                    let error = ProtocolError::new(1047, "08S01", format!("invalid command packet: {error}"));
                    send_err_packet(&mut stream, response_seq, &error).await?;
                    if *shutdown_rx.borrow() {
                        session.phase = ConnectionPhase::Closed;
                        info!(%peer, connection_id = session.connection_id, "connection terminated by KILL");
                        break Ok(());
                    }
                    state.update_live_session(&session, "Sleep");
                }
            }
        }
    }
    .await;

    abort_session_if_needed(&state, &mut session, peer);
    result
}

async fn write_packets<W: AsyncWrite + Unpin>(stream: &mut W, start_seq: u8, payloads: &[Vec<u8>]) -> Result<()> {
    let mut seq = start_seq;
    for payload in payloads {
        write_packet(stream, seq, payload).await?;
        seq = seq.wrapping_add(1);
    }
    Ok(())
}

async fn send_err_packet<W: AsyncWrite + Unpin>(stream: &mut W, seq: u8, error: &ProtocolError) -> Result<()> {
    let payload = encode_err_packet(error.code, error.sql_state, &error.message);
    write_packet(stream, seq, &payload).await?;
    Ok(())
}

fn abort_session_if_needed(state: &ServerState, session: &mut SessionState, peer: SocketAddr) {
    state.remove_live_session(session.session_id);
    state.audit_log.record_simple(session.session_id, session.authenticated_user.as_deref().unwrap_or(""), &peer.ip().to_string(), AuditAction::Disconnect, true, "");
    if !session.in_transaction {
        return;
    }

    state.abort_session(session.session_id);
    session.finish_transaction();
    warn!(
        %peer,
        connection_id = session.connection_id,
        "active transaction rolled back because connection closed"
    );
}

/// Sanitize SQL for logging: redact string literals and password values.
/// This prevents sensitive data (passwords, PII, large blobs) from leaking into logs.
fn sanitize_sql_for_log(sql: &str) -> String {
    const MAX_LOG_LEN: usize = 512;
    let redacted = redact_sql_literals(sql);
    if redacted.len() <= MAX_LOG_LEN {
        redacted
    } else {
        let end = redacted.floor_char_boundary(MAX_LOG_LEN);
        format!("{}... ({} bytes total)", &redacted[..end], sql.len())
    }
}
