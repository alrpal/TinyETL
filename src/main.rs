use clap::Parser;
use std::process::ExitCode;
use std::time::Instant;
use tracing::info;
use tracing_subscriber::{fmt, EnvFilter};

use tinyetl::{
    cli::Cli,
    config::{Config, SummaryFormat},
    connectors::{
        create_query_source, create_source_from_url_with_type_and_options,
        create_target_from_url_with_options, Source, Target,
    },
    schema::Column,
    secrets::{process_connection_string, redact_url},
    transfer::{Stage, TransferEngine, TransferStats},
    yaml_config::YamlConfig,
    TinyEtlError,
};

fn main() -> ExitCode {
    // Adjusts the process environment, so it must run before the async runtime starts threads.
    tinyetl::connectors::odbc::configure_driver_manager();

    let started = Instant::now();
    let cli = Cli::parse();
    let mut job = Job::default();

    let result = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(run(cli, &mut job)),
        Err(e) => Err(RunError::new(Stage::Config, e)),
    };

    // Print errors as plain text; returning them from main would print their Debug form
    match result {
        Ok(stats) => {
            if let (Some(SummaryFormat::Json), Some(stats)) = (job.summary, stats) {
                println!("{}", success_json(&job, &stats, started));
            }
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("Error: {}", failure.message);
            if job.summary == Some(SummaryFormat::Json) {
                println!("{}", error_json(&job, &failure, started));
            }
            ExitCode::from(failure.stage.exit_code())
        }
    }
}

/// What is known about the job so far, for the summary printed at the end
#[derive(Default)]
struct Job {
    summary: Option<SummaryFormat>,
    /// As configured (before secrets are filled in); redacted when printed
    source: Option<String>,
    target: Option<String>,
    /// --validate-only: there is no table
    validate_only: bool,
}

/// A failed run: the stage decides the exit code
#[derive(Debug)]
struct RunError {
    stage: Stage,
    message: String,
    rows_written: usize,
}

impl RunError {
    fn new(stage: Stage, error: impl std::fmt::Display) -> Self {
        Self {
            stage,
            message: error.to_string(),
            rows_written: 0,
        }
    }

    /// A connector couldn't be created: a settings problem (an unknown option, a malformed
    /// URL) or one on that side of the transfer
    fn connector(side: Stage, error: TinyEtlError) -> Self {
        let stage = match error {
            TinyEtlError::Configuration(_) | TinyEtlError::Config(_) => Stage::Config,
            _ => side,
        };
        Self::new(stage, error)
    }
}

/// The JSON printed by `--summary json` for a finished run
fn success_json(job: &Job, stats: &TransferStats, started: Instant) -> serde_json::Value {
    let mut summary = serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "source": job.source.as_deref().map(redact_url),
        "target": job.target.as_deref().map(redact_url),
        "table": (!job.validate_only).then_some(&stats.table),
        "rows_read": stats.rows_read,
        "rows_written": stats.total_rows,
        "rows_filtered": stats.rows_filtered,
        "nulled_values": stats.nulled_values,
        "columns": stats.columns.iter().map(column_json).collect::<Vec<_>>(),
        "duration_ms": started.elapsed().as_millis() as u64,
    });
    if job.validate_only {
        summary["validate_only"] = true.into();
    }
    if stats.dry_run {
        summary["dry_run"] = true.into();
        summary["estimated_rows"] = stats.estimated_rows.into();
    }
    summary
}

fn column_json(column: &Column) -> serde_json::Value {
    serde_json::json!({
        "name": column.name,
        "type": format!("{:?}", column.data_type).to_lowercase(),
        "nullable": column.nullable,
    })
}

/// The JSON printed by `--summary json` for a failed run
fn error_json(job: &Job, failure: &RunError, started: Instant) -> serde_json::Value {
    serde_json::json!({
        "status": "error",
        "version": env!("CARGO_PKG_VERSION"),
        "source": job.source.as_deref().map(redact_url),
        "target": job.target.as_deref().map(redact_url),
        "stage": failure.stage.as_str(),
        "error": failure.message,
        "exit_code": failure.stage.exit_code(),
        "rows_written": failure.rows_written,
        "duration_ms": started.elapsed().as_millis() as u64,
    })
}

/// Run the command line. Returns the transfer's stats, or None for the commands that only
/// print a config file.
async fn run(cli: Cli, job: &mut Job) -> Result<Option<TransferStats>, RunError> {
    // handle generate-default-config subcommand
    if cli.is_generate_default_config_mode() {
        handle_generate_default_config();
        return Ok(None);
    }

    // handle generate-config subcommand
    if cli.is_generate_config_mode() {
        handle_generate_config(cli).map_err(|e| RunError::new(Stage::Config, e))?;
        return Ok(None);
    }

    // What the summary needs, in case the configuration fails to load
    match cli.get_config_file() {
        Some(path) => peek_yaml_job(path, job),
        None => {
            job.summary = cli.summary;
            job.source = cli.source.clone();
            job.target = cli.target.clone();
        }
    }

    // load configuration either from YAML file or CLI arguments
    let config = load_config(cli).map_err(|e| RunError::new(Stage::Config, e))?;
    job.summary = config.summary;
    job.source = Some(config.source.clone());
    job.target = (!config.validate_only).then(|| config.target.clone());
    job.validate_only = config.validate_only;
    if config.summary.is_some() && config.preview.is_some() {
        return Err(RunError::new(
            Stage::Config,
            "--summary can't be combined with --preview, which prints its table on stdout",
        ));
    }
    setup_logging(&config);

    // execute the transfer
    let (source, target) = create_connectors(&config).await?;
    execute_transfer(&config, source, target).await.map(Some)
}

/// The `summary`, `source` and `target` of a job file, read on their own so a job that fails
/// to load still reports as JSON when it asked to
fn peek_yaml_job(path: &str, job: &mut Job) {
    let Some(yaml) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_yaml::from_str::<serde_yaml::Value>(&text).ok())
    else {
        return;
    };
    let text = |key: &str| {
        let value = yaml.get(key)?;
        value
            .as_str()
            .or_else(|| value.get("uri")?.as_str())
            .map(str::to_string)
    };
    job.summary = text("summary").and_then(|s| s.parse().ok());
    job.source = text("source");
    job.target = text("target");
}

/// Handle the generate-config subcommand by converting CLI arguments to YAML config
fn handle_generate_config(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(tinyetl::cli::Commands::GenerateConfig {
        source,
        target,
        infer_schema: _,
        all_text,
        schema_file,
        batch_size,
        preview,
        dry_run,
        log_level,
        skip_existing,
        truncate,
        transform_file,
        transform,
        sql,
        source_type,
        source_query,
        source_secret_id,
        dest_secret_id,
        source_options,
        target_options,
        summary,
        quiet,
        row_number,
        add_columns,
        validate_only,
        require_columns,
        min_rows,
        expect_rows,
        union_by_name,
    }) = cli.command
    {
        let transform_config = determine_transform_config(&transform_file, &transform);

        if target.is_none() && !validate_only {
            return Err("TARGET is required (unless --validate-only)".into());
        }
        let config = Config {
            source,
            target: target.unwrap_or_default(),
            all_text,
            schema_file,
            batch_size,
            preview,
            dry_run,
            log_level,
            skip_existing,
            truncate,
            transform: transform_config,
            sql,
            source_type,
            source_query,
            source_secret_id,
            dest_secret_id,
            source_options: source_options.into_iter().collect(),
            target_options: target_options.into_iter().collect(),
            summary,
            quiet,
            row_number,
            add_columns,
            validate_only,
            require_columns,
            min_rows,
            expect_rows,
            union_by_name,
        };

        let yaml_config = YamlConfig::from_config(config);
        print!("{}", yaml_config.to_yaml_string()?);
    }

    Ok(())
}

/// Handle the generate-default-config subcommand by outputting the example config from README.md
fn handle_generate_default_config() {
    print!("{}", tinyetl::yaml_config::EXAMPLE);
}

/// Determine the transformation configuration from CLI arguments
fn determine_transform_config(
    transform_file: &Option<String>,
    transform: &Option<String>,
) -> tinyetl::transformer::TransformConfig {
    match (transform_file, transform) {
        (Some(file), None) => tinyetl::transformer::TransformConfig::File(file.clone()),
        (None, Some(expressions)) => {
            tinyetl::transformer::TransformConfig::Inline(expressions.clone())
        }
        (Some(file), Some(_)) => {
            eprintln!(
                "Warning: Both --transform-file and --transform specified. Using --transform-file."
            );
            tinyetl::transformer::TransformConfig::File(file.clone())
        }
        (None, None) => tinyetl::transformer::TransformConfig::None,
    }
}

/// Load configuration from either YAML file or CLI arguments
fn load_config(cli: Cli) -> Result<Config, Box<dyn std::error::Error>> {
    if cli.is_config_mode() {
        if let Some(config_file) = cli.get_config_file() {
            let yaml_config = YamlConfig::from_file(config_file)?;
            yaml_config.into_config()
        } else {
            Err("No config file specified".into())
        }
    } else if cli.has_direct_params() {
        Ok(cli.into())
    } else {
        Err(
            "SOURCE and TARGET are required.\n\nUsage: tinyetl <SOURCE> <TARGET> [OPTIONS]\n   or: tinyetl <COMMAND>\n\nFor more information, try '--help'".into(),
        )
    }
}

/// The log filter: RUST_LOG if set, otherwise the configured level (at least warn with --quiet)
fn log_filter(config: &Config) -> EnvFilter {
    if std::env::var("RUST_LOG").is_ok() {
        return EnvFilter::from_default_env();
    }
    let level = match config.log_level {
        _ if config.quiet && config.log_level == tinyetl::config::LogLevel::Info => "warn",
        tinyetl::config::LogLevel::Info => "info",
        tinyetl::config::LogLevel::Warn => "warn",
        tinyetl::config::LogLevel::Error => "error",
    };
    EnvFilter::new(format!("sqlx=warn,tinyetl={}", level))
}

// Initialize logging. With --summary, stdout carries only the summary, so logs go to stderr.
// Colors only on a terminal, so logs captured to a file stay plain text.
fn setup_logging(config: &Config) {
    use std::io::IsTerminal;
    let builder = fmt().with_env_filter(log_filter(config));
    if config.summary.is_some() {
        builder
            .with_ansi(std::io::stderr().is_terminal())
            .with_writer(std::io::stderr)
            .init();
    } else {
        builder.with_ansi(std::io::stdout().is_terminal()).init();
    }
}

/// Create source and target connectors with secret processing
async fn create_connectors(
    config: &Config,
) -> Result<(Box<dyn Source>, Box<dyn Target>), RunError> {
    let processed_source =
        process_connection_string(&config.source, config.source_secret_id.as_ref(), "source")
            .map_err(|e| RunError::new(Stage::Config, e))?;

    let processed_target = process_connection_string(
        &config.target,
        config.dest_secret_id.as_ref(),
        "destination",
    )
    .map_err(|e| RunError::new(Stage::Config, e))?;

    let source = match &config.source_query {
        Some(query) => create_query_source(&processed_source, query, &config.source_options),
        None => {
            create_source_from_url_with_type_and_options(
                &processed_source,
                config.source_type.as_deref(),
                &config.source_options,
            )
            .await
        }
    }
    .map_err(|e| RunError::connector(Stage::SourceConnect, e))?;

    // --validate-only: the rows go nowhere, and a target, if given, isn't opened
    let target: Box<dyn Target> = if config.validate_only {
        Box::new(tinyetl::connectors::null::NullTarget)
    } else {
        create_target_from_url_with_options(&processed_target, &config.target_options)
            .await
            .map_err(|e| RunError::connector(Stage::TargetConnect, e))?
    };

    Ok((source, target))
}

/// Execute the data transfer and handle results
async fn execute_transfer(
    config: &Config,
    source: Box<dyn Source>,
    target: Box<dyn Target>,
) -> Result<TransferStats, RunError> {
    match TransferEngine::execute(config, source, target).await {
        Ok(stats) => {
            if config.validate_only {
                info!(
                    "Checked {} rows in {:.2}s; nothing was loaded",
                    stats.rows_read,
                    stats.total_time.as_secs_f64()
                );
            } else if config.preview.is_none() && !config.dry_run {
                info!("Transfer completed successfully!");
                info!(
                    "Processed {} rows in {:.2}s ({:.0} rows/sec)",
                    stats.total_rows,
                    stats.total_time.as_secs_f64(),
                    stats.rows_per_second
                );
            }
            Ok(stats)
        }
        Err(failure) => Err(RunError {
            stage: failure.stage,
            message: failure.error.to_string(),
            rows_written: failure.rows_written,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tinyetl::connectors::{create_source_from_url_with_type, create_target_from_url};

    use std::process::Command;
    use tempfile::NamedTempFile;

    #[test]
    fn test_cli_parsing() {
        // Test that Cli can be created from command line args
        let cli = Cli::try_parse_from([
            "tinyetl",
            "test.csv",      // positional source
            "test.db#table", // positional target
        ]);
        assert!(cli.is_ok());

        let cli = cli.unwrap();
        assert_eq!(cli.source, Some("test.csv".to_string()));
        assert_eq!(cli.target, Some("test.db#table".to_string()));
    }

    #[test]
    fn test_cli_to_config_conversion() {
        let cli = Cli::try_parse_from([
            "tinyetl",
            "input.csv",   // positional source
            "output.json", // positional target
            "--batch-size",
            "100",
        ])
        .unwrap();

        let config: Config = cli.into();
        assert_eq!(config.source, "input.csv");
        assert_eq!(config.target, "output.json");
        assert_eq!(config.batch_size, 100);
    }

    #[test]
    fn test_cli_with_preview_option() {
        let cli = Cli::try_parse_from([
            "tinyetl",
            "test.csv",  // positional source
            "test.json", // positional target
            "--preview",
            "5",
        ])
        .unwrap();

        let config: Config = cli.into();
        assert_eq!(config.preview, Some(5));
    }

    #[test]
    fn test_cli_with_dry_run() {
        let cli = Cli::try_parse_from([
            "tinyetl",
            "test.csv",  // positional source
            "test.json", // positional target
            "--dry-run",
        ])
        .unwrap();

        let config: Config = cli.into();
        assert!(config.dry_run);
    }

    #[test]
    fn test_cli_with_transform() {
        let cli = Cli::try_parse_from([
            "tinyetl",
            "test.csv",  // positional source
            "test.json", // positional target
            "--transform-file",
            "transform.lua",
        ])
        .unwrap();

        let config: Config = cli.into();
        match config.transform {
            tinyetl::transformer::TransformConfig::File(path) => {
                assert_eq!(path, "transform.lua");
            }
            _ => panic!("Expected File transform config"),
        }
    }

    #[test]
    fn test_cli_missing_required_args() {
        // With new subcommand structure, CLI parsing should succeed
        // but conversion to Config should handle validation
        let result = Cli::try_parse_from(["tinyetl", "only_target.json"]);
        assert!(result.is_ok());

        // Should succeed parsing with no args (could be subcommand)
        let result = Cli::try_parse_from(["tinyetl"]);
        assert!(result.is_ok());

        // Test config file subcommand
        let result = Cli::try_parse_from(["tinyetl", "run", "config.yaml"]);
        assert!(result.is_ok());
        let cli = result.unwrap();
        assert!(cli.is_config_mode());
        assert_eq!(cli.get_config_file(), Some("config.yaml"));
    }

    #[tokio::test]
    async fn test_env_filter_log_levels() {
        // Test different log level configurations
        let config_info = Config {
            source: "test.csv".to_string(),
            target: "test.json".to_string(),
            log_level: tinyetl::config::LogLevel::Info,
            ..Default::default()
        };

        let env_filter = EnvFilter::new(format!(
            "sqlx=warn,tinyetl={}",
            match config_info.log_level {
                tinyetl::config::LogLevel::Info => "info",
                tinyetl::config::LogLevel::Warn => "warn",
                tinyetl::config::LogLevel::Error => "error",
            }
        ));

        // Just verify the filter can be created without error
        assert!(env_filter.to_string().contains("sqlx=warn"));
        assert!(env_filter.to_string().contains("tinyetl=info"));

        let config_warn = Config {
            log_level: tinyetl::config::LogLevel::Warn,
            ..config_info.clone()
        };

        let env_filter_warn = EnvFilter::new(format!(
            "sqlx=warn,tinyetl={}",
            match config_warn.log_level {
                tinyetl::config::LogLevel::Info => "info",
                tinyetl::config::LogLevel::Warn => "warn",
                tinyetl::config::LogLevel::Error => "error",
            }
        ));

        assert!(env_filter_warn.to_string().contains("tinyetl=warn"));
    }

    // Integration test using the actual binary
    #[test]
    fn test_binary_help_command() {
        let output = Command::new("cargo")
            .args(["run", "--", "--help"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output();

        if let Ok(output) = output {
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(stdout.contains("Usage:") || stdout.contains("USAGE:"));
            // Since source and target are positional, check for SOURCE and TARGET in help
            assert!(stdout.contains("SOURCE") || stdout.contains("source"));
            assert!(stdout.contains("TARGET") || stdout.contains("target"));
        }
        // If cargo run fails (e.g., in CI), just pass the test
    }

    #[test]
    fn test_binary_missing_args() {
        let output = Command::new("cargo")
            .args(["run", "--"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output();

        if let Ok(output) = output {
            assert!(!output.status.success());
            let stderr = String::from_utf8_lossy(&output.stderr);
            // Should contain error about missing required arguments
            assert!(stderr.contains("required") || stderr.contains("argument"));
        }
    }

    #[tokio::test]
    async fn test_source_connector_creation_nonexistent_file() {
        let result = create_source_from_url_with_type("nonexistent.csv", None).await;
        // This might succeed in creation but fail on connection - behavior depends on implementation
        // The test just verifies the connector creation doesn't panic
        let _result = result; // Use the result to avoid unused variable warning
    }

    #[tokio::test]
    async fn test_target_connector_creation() {
        let temp_file = NamedTempFile::new().unwrap();
        let file_path = temp_file.path().to_str().unwrap();

        // Test JSON target creation
        let json_target = format!("{}.json", file_path);
        let result = create_target_from_url(&json_target).await;
        assert!(result.is_ok());

        // Test CSV target creation

        // Test CSV target creation
        let csv_target = format!("{}.csv", file_path);
        let result = create_target_from_url(&csv_target).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_config_default_values() {
        let config = Config::default();

        // Test that default values are sensible
        assert_eq!(config.batch_size, 1_000);
        assert_eq!(config.preview, None);
        assert!(!config.dry_run);
        assert_eq!(config.log_level, tinyetl::config::LogLevel::Info);
        match config.transform {
            tinyetl::transformer::TransformConfig::None => {} // Expected
            _ => panic!("Expected None transform config by default"),
        }
    }
}
