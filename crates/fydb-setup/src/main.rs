use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::Command,
};

use fydb_common::ServerConfig;

// ── ANSI colors ──────────────────────────────────────────────────────────────

const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const CYAN: &str = "\x1b[36m";
const BOLD: &str = "\x1b[1m";
const RESET: &str = "\x1b[0m";

// ── Helpers ──────────────────────────────────────────────────────────────────

fn print_banner() {
    println!();
    println!("{BOLD}{CYAN}╔══════════════════════════════════════════════════════════╗{RESET}");
    println!("{BOLD}{CYAN}║           FYDB Database Server — Setup Wizard           ║{RESET}");
    println!("{BOLD}{CYAN}║          MySQL-Compatible Database Engine v0.1          ║{RESET}");
    println!("{BOLD}{CYAN}╚══════════════════════════════════════════════════════════╝{RESET}");
    println!();
    println!("  This wizard will guide you through the initial configuration");
    println!("  of your FYDB server. Press Enter to accept the [default] value.");
    println!();
}

fn prompt(label: &str, default: &str) -> String {
    print!("  {BOLD}{label}{RESET} [{GREEN}{default}{RESET}]: ");
    io::stdout().flush().unwrap();
    let mut input = String::new();
    io::stdin().lock().read_line(&mut input).unwrap();
    let trimmed = input.trim();
    if trimmed.is_empty() {
        default.to_string()
    } else {
        trimmed.to_string()
    }
}

fn prompt_password(label: &str) -> String {
    loop {
        print!("  {BOLD}{label}{RESET}: ");
        io::stdout().flush().unwrap();
        let mut input = String::new();
        io::stdin().lock().read_line(&mut input).unwrap();
        let trimmed = input.trim().to_string();
        if trimmed.is_empty() {
            println!("    {YELLOW}⚠ Password cannot be empty.{RESET}");
            continue;
        }
        if trimmed.len() < 4 {
            println!("    {YELLOW}⚠ Password must be at least 4 characters.{RESET}");
            continue;
        }
        // Confirm
        print!("  {BOLD}Confirm password{RESET}: ");
        io::stdout().flush().unwrap();
        let mut confirm = String::new();
        io::stdin().lock().read_line(&mut confirm).unwrap();
        if confirm.trim() != trimmed {
            println!("    {YELLOW}⚠ Passwords do not match. Please try again.{RESET}");
            continue;
        }
        return trimmed;
    }
}

fn prompt_yes_no(label: &str, default_yes: bool) -> bool {
    let hint = if default_yes { "Y/n" } else { "y/N" };
    print!("  {BOLD}{label}{RESET} [{GREEN}{hint}{RESET}]: ");
    io::stdout().flush().unwrap();
    let mut input = String::new();
    io::stdin().lock().read_line(&mut input).unwrap();
    let trimmed = input.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        default_yes
    } else {
        trimmed.starts_with('y')
    }
}

fn prompt_choice(label: &str, options: &[(&str, &str)], default_idx: usize) -> usize {
    println!("  {BOLD}{label}{RESET}");
    for (i, (_key, desc)) in options.iter().enumerate() {
        let marker = if i == default_idx { " (default)" } else { "" };
        println!("    {CYAN}{}{RESET}. {}{}", i + 1, desc, marker);
    }
    print!("  Choice [{GREEN}{}{RESET}]: ", default_idx + 1);
    io::stdout().flush().unwrap();
    let mut input = String::new();
    io::stdin().lock().read_line(&mut input).unwrap();
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return default_idx;
    }
    trimmed.parse::<usize>().unwrap_or(default_idx + 1).saturating_sub(1).min(options.len() - 1)
}

fn section(title: &str) {
    println!();
    println!("  {BOLD}━━━ {title} ━━━{RESET}");
    println!();
}

fn ensure_dir(path: &Path) -> io::Result<()> {
    if !path.exists() {
        fs::create_dir_all(path)?;
        println!("    {GREEN}✓{RESET} Created directory: {}", path.display());
    } else {
        println!("    {GREEN}✓{RESET} Directory exists: {}", path.display());
    }
    Ok(())
}

// ── Platform detection ───────────────────────────────────────────────────────

fn detect_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Unknown"
    }
}

fn default_install_dir() -> String {
    if cfg!(target_os = "macos") {
        "/usr/local/fydb".to_string()
    } else if cfg!(target_os = "linux") {
        "/opt/fydb".to_string()
    } else if cfg!(target_os = "windows") {
        r"C:\Program Files\FYDB".to_string()
    } else {
        "./fydb".to_string()
    }
}

fn default_data_dir(base: &str) -> String {
    let p = PathBuf::from(base).join("data");
    p.to_string_lossy().to_string()
}

fn default_config_path(base: &str) -> String {
    let p = PathBuf::from(base).join("server.toml");
    p.to_string_lossy().to_string()
}

fn default_var_dir(base: &str) -> String {
    let p = PathBuf::from(base).join("var");
    p.to_string_lossy().to_string()
}

// ── Timezone helpers ─────────────────────────────────────────────────────────

const TIMEZONE_OPTIONS: &[(&str, &str)] = &[
    ("+08:00", "China Standard Time (UTC+8)"),
    ("+09:00", "Japan/Korea Standard Time (UTC+9)"),
    ("+00:00", "UTC (Coordinated Universal Time)"),
    ("-05:00", "US Eastern Time (UTC-5)"),
    ("-08:00", "US Pacific Time (UTC-8)"),
    ("+01:00", "Central European Time (UTC+1)"),
    ("+05:30", "India Standard Time (UTC+5:30)"),
    ("custom", "Enter custom timezone offset"),
];

// ── Service templates ────────────────────────────────────────────────────────

fn generate_systemd_unit(base_dir: &str, config_path: &str, root_password: &str) -> String {
    let bin = PathBuf::from(base_dir).join("bin").join("fydb-server");
    format!(
        r#"[Unit]
Description=FYDB Database Server
After=network.target
Documentation=https://github.com/anakinf/fydb

[Service]
Type=simple
User=fydb
Group=fydb
Environment=FYDB_BOOTSTRAP_ROOT_PASSWORD={root_password}
ExecStart={bin} --config {config_path}
Restart=on-failure
RestartSec=5s
LimitNOFILE=65535
WorkingDirectory={base_dir}

[Install]
WantedBy=multi-user.target
"#,
        bin = bin.display(),
        config_path = config_path,
        root_password = root_password,
        base_dir = base_dir,
    )
}

fn generate_launchd_plist(base_dir: &str, config_path: &str, root_password: &str) -> String {
    let bin = PathBuf::from(base_dir).join("bin").join("fydb-server");
    let log_out = PathBuf::from(base_dir).join("var").join("fydb.out.log");
    let log_err = PathBuf::from(base_dir).join("var").join("fydb.err.log");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
  "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.fydb.server</string>
    <key>ProgramArguments</key>
    <array>
        <string>{bin}</string>
        <string>--config</string>
        <string>{config_path}</string>
    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>FYDB_BOOTSTRAP_ROOT_PASSWORD</key>
        <string>{root_password}</string>
    </dict>
    <key>WorkingDirectory</key>
    <string>{base_dir}</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{log_out}</string>
    <key>StandardErrorPath</key>
    <string>{log_err}</string>
</dict>
</plist>
"#,
        bin = bin.display(),
        config_path = config_path,
        root_password = root_password,
        base_dir = base_dir,
        log_out = log_out.display(),
        log_err = log_err.display(),
    )
}

// ── Main ─────────────────────────────────────────────────────────────────────

fn main() {
    print_banner();

    let platform = detect_platform();
    println!("  {GREEN}✓{RESET} Detected platform: {BOLD}{platform}{RESET}");

    // ── Step 1: Install directory ────────────────────────────────────────
    section("1/6  Installation Directory");
    let default_base = default_install_dir();
    let base_dir = prompt("Install directory", &default_base);

    // ── Step 2: Network ──────────────────────────────────────────────────
    section("2/6  Network Configuration");
    let bind_host = prompt("Bind address", "0.0.0.0");
    let port_str = prompt("Port", "3306");
    let port: u16 = port_str.parse().unwrap_or(3306);
    if port == 3306 {
        println!("    {YELLOW}ℹ Port 3306 is also the default MySQL port.{RESET}");
        println!("    {YELLOW}  Make sure no other MySQL instance is running.{RESET}");
    }

    // ── Step 3: Root password ────────────────────────────────────────────
    section("3/6  Root Account");
    println!("  Set the password for the root administrator account.");
    println!("  (Similar to MySQL's mysql_secure_installation)");
    println!();
    let root_password = prompt_password("Root password");
    println!("    {GREEN}✓{RESET} Root password set.");

    // ── Step 4: Timezone ─────────────────────────────────────────────────
    section("4/6  Timezone");
    println!("  Select the default server timezone for NOW(), CURDATE(), etc.");
    println!();
    let tz_idx = prompt_choice("Timezone", TIMEZONE_OPTIONS, 0);
    let timezone = if tz_idx == TIMEZONE_OPTIONS.len() - 1 {
        // Custom
        let custom = prompt("Custom timezone offset (e.g. +05:30, -03:00)", "+08:00");
        if fydb_storage::parse_timezone_offset(&custom).is_none() {
            println!("    {YELLOW}⚠ Invalid timezone format, using +08:00{RESET}");
            "+08:00".to_string()
        } else {
            custom
        }
    } else {
        TIMEZONE_OPTIONS[tz_idx].0.to_string()
    };
    println!("    {GREEN}✓{RESET} Timezone: {BOLD}{timezone}{RESET}");

    // ── Step 5: Advanced ─────────────────────────────────────────────────
    section("5/6  Advanced Options");
    let max_conn_str = prompt("Max connections", "100");
    let max_connections: u64 = max_conn_str.parse().unwrap_or(100);

    let enable_tls = prompt_yes_no("Enable TLS encryption?", false);
    let mut tls_cert_path = String::new();
    let mut tls_key_path = String::new();
    if enable_tls {
        tls_cert_path = prompt("TLS certificate path (.crt/.pem)", "./var/tls/server.crt");
        tls_key_path = prompt("TLS private key path (.key/.pem)", "./var/tls/server.key");
    }

    // ── Step 6: Review & confirm ─────────────────────────────────────────
    section("6/6  Configuration Summary");

    let var_dir = default_var_dir(&base_dir);
    let data_dir = default_data_dir(&base_dir);
    let config_path = default_config_path(&base_dir);
    let catalog_path = format!("{}/catalog.toml", var_dir);
    let redo_path = format!("{}/redo.log", var_dir);
    let undo_path = format!("{}/undo.log", var_dir);
    let backup_path = format!("{}/backups", var_dir);

    println!("  ┌─────────────────────────────────────────────────────┐");
    println!("  │  Install directory : {:<30}│", base_dir);
    println!("  │  Config file       : {:<30}│", config_path);
    println!("  │  Data directory    : {:<30}│", data_dir);
    println!("  │  Bind address      : {:<30}│", format!("{}:{}", bind_host, port));
    println!("  │  Root password     : {:<30}│", "********");
    println!("  │  Timezone          : {:<30}│", timezone);
    println!("  │  Max connections   : {:<30}│", max_connections);
    println!("  │  TLS               : {:<30}│", if enable_tls { "Enabled" } else { "Disabled" });
    println!("  └─────────────────────────────────────────────────────┘");
    println!();

    if !prompt_yes_no("Proceed with installation?", true) {
        println!();
        println!("  {YELLOW}Installation cancelled.{RESET}");
        return;
    }

    // ── Execute installation ─────────────────────────────────────────────
    println!();
    println!("  {BOLD}Installing...{RESET}");
    println!();

    // Create directories
    let base = Path::new(&base_dir);
    if let Err(e) = ensure_dir(base) {
        eprintln!("    {YELLOW}⚠ Failed to create {}: {}{RESET}", base.display(), e);
        eprintln!("    You may need to run with sudo/admin privileges.");
        return;
    }
    let _ = ensure_dir(&base.join("bin"));
    let _ = ensure_dir(Path::new(&var_dir));
    let _ = ensure_dir(Path::new(&data_dir));
    let _ = ensure_dir(Path::new(&backup_path));
    if enable_tls {
        let tls_dir = base.join("var").join("tls");
        let _ = ensure_dir(&tls_dir);
    }

    // Copy binaries (if available in same directory as setup)
    let self_exe = env::current_exe().unwrap_or_default();
    let self_dir = self_exe.parent().unwrap_or(Path::new("."));
    let server_bin = self_dir.join("fydb-server");
    let cli_bin = self_dir.join("fydb-cli");
    let bin_dir = base.join("bin");

    if server_bin.exists() {
        let dest = bin_dir.join("fydb-server");
        match fs::copy(&server_bin, &dest) {
            Ok(_) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o755));
                }
                println!("    {GREEN}✓{RESET} Installed fydb-server → {}", dest.display());
            }
            Err(e) => println!("    {YELLOW}⚠ Could not copy fydb-server: {}{RESET}", e),
        }
    } else {
        println!("    {YELLOW}ℹ fydb-server binary not found next to setup.{RESET}");
        println!("      Build with: cargo build --release -p fydb-server");
        println!("      Then copy target/release/fydb-server to {}", bin_dir.display());
    }

    if cli_bin.exists() {
        let dest = bin_dir.join("fydb-cli");
        match fs::copy(&cli_bin, &dest) {
            Ok(_) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o755));
                }
                println!("    {GREEN}✓{RESET} Installed fydb-cli → {}", dest.display());
            }
            Err(e) => println!("    {YELLOW}⚠ Could not copy fydb-cli: {}{RESET}", e),
        }
    }

    // Generate config file
    let config = ServerConfig {
        bind_host: bind_host.clone(),
        port,
        catalog_snapshot_path: catalog_path.clone(),
        redo_log_path: redo_path.clone(),
        undo_log_path: undo_path.clone(),
        backup_root_path: backup_path.clone(),
        data_dir: data_dir.clone(),
        max_connections,
        default_time_zone: timezone.clone(),
        tls_enabled: enable_tls,
        tls_cert_path: tls_cert_path.clone(),
        tls_key_path: tls_key_path.clone(),
        ..ServerConfig::default()
    };

    let toml_str = generate_config_toml(&config, &root_password);
    match fs::write(&config_path, &toml_str) {
        Ok(_) => println!("    {GREEN}✓{RESET} Generated config: {}", config_path),
        Err(e) => {
            eprintln!("    {YELLOW}⚠ Failed to write config: {}{RESET}", e);
            return;
        }
    }

    // Generate system service file (optional)
    println!();
    let install_service = prompt_yes_no("Install as system service (auto-start on boot)?", false);
    if install_service {
        install_system_service(&base_dir, &config_path, &root_password, platform);
    }

    // ── Done ─────────────────────────────────────────────────────────────
    println!();
    println!("  {BOLD}{GREEN}╔══════════════════════════════════════════════════════════╗{RESET}");
    println!("  {BOLD}{GREEN}║             Installation Complete!                      ║{RESET}");
    println!("  {BOLD}{GREEN}╚══════════════════════════════════════════════════════════╝{RESET}");
    println!();
    println!("  {BOLD}Quick Start:{RESET}");
    println!();

    let server_path = bin_dir.join("fydb-server");
    if server_path.exists() {
        println!("    # Start the server:");
        println!("    {CYAN}FYDB_BOOTSTRAP_ROOT_PASSWORD={root_password} \\");
        println!("      {} --config {}{RESET}", server_path.display(), config_path);
    } else {
        println!("    # Build and start the server:");
        println!("    {CYAN}cargo build --release -p fydb-server{RESET}");
        println!("    {CYAN}FYDB_BOOTSTRAP_ROOT_PASSWORD={root_password} \\");
        println!("      target/release/fydb-server --config {}{RESET}", config_path);
    }

    println!();
    println!("    # Connect with any MySQL client:");
    println!("    {CYAN}mysql -h {bind_host} -P {port} -u root -p{RESET}");
    println!();

    if install_service {
        if platform == "Linux" {
            println!("    # Or use systemd:");
            println!("    {CYAN}sudo systemctl start fydb{RESET}");
            println!("    {CYAN}sudo systemctl status fydb{RESET}");
        } else if platform == "macOS" {
            println!("    # Or use launchctl:");
            println!("    {CYAN}sudo launchctl load /Library/LaunchDaemons/com.fydb.server.plist{RESET}");
        }
        println!();
    }

    println!("  {BOLD}Configuration:{RESET}  {}", config_path);
    println!("  {BOLD}Data directory:{RESET}  {}", data_dir);
    println!("  {BOLD}Documentation:{RESET}   https://github.com/anakinf/fydb");
    println!();
}

fn install_system_service(base_dir: &str, config_path: &str, root_password: &str, platform: &str) {
    match platform {
        "Linux" => {
            let unit = generate_systemd_unit(base_dir, config_path, root_password);
            let service_path = "/etc/systemd/system/fydb.service";
            println!();
            println!("    Systemd service file content:");
            println!("    {CYAN}────────────────────────────────{RESET}");
            for line in unit.lines() {
                println!("    {line}");
            }
            println!("    {CYAN}────────────────────────────────{RESET}");
            println!();

            match fs::write(service_path, &unit) {
                Ok(_) => {
                    println!("    {GREEN}✓{RESET} Written to {service_path}");
                    // Try to create fydb user
                    let _ = Command::new("useradd")
                        .args(["--system", "--no-create-home", "--shell", "/usr/sbin/nologin", "fydb"])
                        .output();
                    let _ = Command::new("systemctl").arg("daemon-reload").output();
                    let _ = Command::new("systemctl").args(["enable", "fydb"]).output();
                    println!("    {GREEN}✓{RESET} Service enabled (fydb.service)");
                    println!("    Run: {CYAN}sudo systemctl start fydb{RESET}");
                }
                Err(e) => {
                    println!("    {YELLOW}⚠ Could not write to {service_path}: {e}{RESET}");
                    println!("    You may need sudo. Save the above content manually.");
                    let fallback = PathBuf::from(base_dir).join("fydb.service");
                    let _ = fs::write(&fallback, &unit);
                    println!("    Saved to: {}", fallback.display());
                }
            }
        }
        "macOS" => {
            let plist = generate_launchd_plist(base_dir, config_path, root_password);
            let plist_path = "/Library/LaunchDaemons/com.fydb.server.plist";
            println!();
            println!("    LaunchDaemon plist content:");
            println!("    {CYAN}────────────────────────────────{RESET}");
            for line in plist.lines() {
                println!("    {line}");
            }
            println!("    {CYAN}────────────────────────────────{RESET}");
            println!();

            match fs::write(plist_path, &plist) {
                Ok(_) => {
                    println!("    {GREEN}✓{RESET} Written to {plist_path}");
                    println!("    Run: {CYAN}sudo launchctl load {plist_path}{RESET}");
                }
                Err(e) => {
                    println!("    {YELLOW}⚠ Could not write to {plist_path}: {e}{RESET}");
                    println!("    You may need sudo. Save the above content manually.");
                    let fallback = PathBuf::from(base_dir).join("com.fydb.server.plist");
                    let _ = fs::write(&fallback, &plist);
                    println!("    Saved to: {}", fallback.display());
                }
            }
        }
        "Windows" => {
            println!("    {YELLOW}ℹ Windows service installation:{RESET}");
            println!("    Use `sc.exe` or NSSM to register FYDB as a Windows service:");
            println!();
            let bin = PathBuf::from(base_dir).join("bin").join("fydb-server.exe");
            println!("    {CYAN}sc.exe create FydbServer binPath= \"{} --config {}\" start= auto{RESET}",
                bin.display(), config_path);
            println!("    {CYAN}sc.exe start FydbServer{RESET}");
        }
        _ => {
            println!("    {YELLOW}ℹ System service installation not supported on this platform.{RESET}");
        }
    }
}

fn generate_config_toml(config: &ServerConfig, root_password: &str) -> String {
    let mut s = String::new();
    s.push_str("# ═══════════════════════════════════════════════════════════════\n");
    s.push_str("# FYDB Server Configuration\n");
    s.push_str(&format!("# Generated by fydb-setup on {}\n", fydb_storage::now_mysql_timestamp()));
    s.push_str("# ═══════════════════════════════════════════════════════════════\n");
    s.push('\n');
    s.push_str("# ── Network ─────────────────────────────────────────────────\n");
    s.push_str(&format!("bind_host = \"{}\"\n", config.bind_host));
    s.push_str(&format!("port = {}\n", config.port));
    s.push_str(&format!("server_version = \"{}\"\n", config.server_version));
    s.push_str(&format!("connect_timeout_ms = {}\n", config.connect_timeout_ms));
    s.push_str(&format!("max_connections = {}\n", config.max_connections));
    s.push('\n');
    s.push_str("# ── Timezone ────────────────────────────────────────────────\n");
    s.push_str("# Affects NOW(), CURDATE(), CURTIME(), table timestamps, etc.\n");
    s.push_str("# Supports: \"+08:00\", \"-05:00\", \"UTC\", \"CST\", \"JST\", etc.\n");
    s.push_str(&format!("default_time_zone = \"{}\"\n", config.default_time_zone));
    s.push('\n');
    s.push_str("# ── Storage Paths ───────────────────────────────────────────\n");
    s.push_str(&format!("catalog_snapshot_path = \"{}\"\n", config.catalog_snapshot_path));
    s.push_str(&format!("redo_log_path = \"{}\"\n", config.redo_log_path));
    s.push_str(&format!("undo_log_path = \"{}\"\n", config.undo_log_path));
    s.push_str(&format!("backup_root_path = \"{}\"\n", config.backup_root_path));
    s.push_str(&format!("data_dir = \"{}\"\n", config.data_dir));
    s.push('\n');
    s.push_str("# ── Performance ─────────────────────────────────────────────\n");
    s.push_str(&format!("lock_wait_timeout_ms = {}\n", config.lock_wait_timeout_ms));
    s.push_str(&format!("idle_timeout_ms = {}\n", config.idle_timeout_ms));
    s.push_str(&format!("read_timeout_ms = {}\n", config.read_timeout_ms));
    s.push_str(&format!("checkpoint_after_transactions = {}\n", config.checkpoint_after_transactions));
    s.push_str(&format!("slow_query_threshold_ms = {}\n", config.slow_query_threshold_ms));
    s.push('\n');
    s.push_str("# ── TLS Encryption ──────────────────────────────────────────\n");
    s.push_str(&format!("tls_enabled = {}\n", config.tls_enabled));
    if config.tls_enabled {
        s.push_str(&format!("tls_cert_path = \"{}\"\n", config.tls_cert_path));
        s.push_str(&format!("tls_key_path = \"{}\"\n", config.tls_key_path));
    } else {
        s.push_str("# tls_cert_path = \"./var/tls/server.crt\"\n");
        s.push_str("# tls_key_path  = \"./var/tls/server.key\"\n");
    }
    s.push('\n');
    s.push_str("# ── Bootstrap ───────────────────────────────────────────────\n");
    s.push_str("# Root password is set via environment variable at first startup:\n");
    s.push_str(&format!("#   FYDB_BOOTSTRAP_ROOT_PASSWORD={}\n", root_password));
    s.push_str("# After first startup, the password is stored in the catalog\n");
    s.push_str("# and the env var is no longer required.\n");
    s
}
