use std::{env, str::FromStr, time::Duration};

use axum::{
    Router,
    http::Method,
    middleware,
    routing::{get, post},
};
use moka::future::Cache;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower_governor::{GovernorLayer, governor::GovernorConfigBuilder};
use tower_http::cors::CorsLayer;
use utils::http::{ForwardedIpExtractor, ResponseCache, caching_middleware};

const CACHE_TIMEOUT_SECONDS: u64 = 60 * 60;
const CACHE_MAX_ITEMS: u64 = 10_000;

mod routes;
mod utils;

use routes::{country, health, history, person, rankings, simulation};
use utils::http::timer_middleware;

const ALLOWED_ORIGINS: &[&str] = &[
    "http://localhost:5173",
    "http://127.0.0.1:5173",
    "https://odds.nmckee.org",
];

struct Config {
    database: PgConnectOptions,
    host: String,
    port: u16,
    max_connections: u32,
    enable_cache: bool,
    enable_rate_limiting: bool,
}

impl Config {
    fn from_env() -> Self {
        let postgres_host = env_string("POSTGRES_HOST", "localhost");
        let postgres_port: u16 = env_parse("POSTGRES_PORT", 5432);
        let user = env_required("POSTGRES_USER");
        let pass = env_required("POSTGRES_PASSWORD");
        let db_name = env_required("POSTGRES_DB");

        let database = PgConnectOptions::new()
            .host(&postgres_host)
            .port(postgres_port)
            .username(&user)
            .password(&pass)
            .database(&db_name)
            .application_name("wca-odds-server");

        Self {
            database,
            host: env_string("HOST", "0.0.0.0"),
            port: env_parse("PORT", 3000),
            max_connections: env_parse("DATABASE_MAX_CONNECTIONS", 10),
            enable_cache: env_flag("ENABLE_CACHE", true),
            enable_rate_limiting: env_flag("ENABLE_RATE_LIMIT", true),
        }
    }
}

fn env_string(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_required(key: &str) -> String {
    env::var(key).unwrap_or_else(|_| panic!("{key} must be set"))
}

fn env_parse<T: FromStr>(key: &str, default: T) -> T {
    match env::var(key) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{key} must be a valid value")),
        Err(_) => default,
    }
}

fn env_flag(key: &str, default: bool) -> bool {
    match env::var(key) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => true,
            "false" | "0" | "no" | "off" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

#[tokio::main]
async fn main() {
    let Config {
        database,
        host,
        port,
        max_connections,
        enable_cache,
        enable_rate_limiting,
    } = Config::from_env();

    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect_with(database)
        .await
        .expect("Failed to connect to Postgres");

    let cors = CorsLayer::new()
        .allow_origin(
            ALLOWED_ORIGINS
                .iter()
                .map(|origin| axum::http::HeaderValue::from_str(origin))
                .collect::<Result<Vec<_>, _>>()
                .expect("Failed to init CORS"),
        )
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([axum::http::header::CONTENT_TYPE]);

    let stats_routes = Router::new()
        .route("/api/simulation", post(simulation::simulation_handler))
        .route("/api/history", post(history::simulation_history_handler));

    let crud_routes = Router::new()
        .route("/api/health", get(health::health_check))
        .route("/api/rankings", post(rankings::rankings_handler))
        .route(
            "/api/rankings/competitor",
            post(rankings::competitor_rankings_history_handler),
        )
        .route("/api/search", get(person::search_handler))
        .route("/api/persons", post(person::person_rank_details))
        .route("/api/countries", get(country::country_list_handler));

    let (stats_routes, crud_routes) = if enable_rate_limiting {
        let stats_governor = GovernorConfigBuilder::default()
            .per_second(5)
            .burst_size(10)
            .key_extractor(ForwardedIpExtractor)
            .finish()
            .expect("Failed to init governor");
        let stats_routes_limited = stats_routes.layer(GovernorLayer::new(stats_governor));

        let crud_governor = GovernorConfigBuilder::default()
            .per_second(20)
            .burst_size(60)
            .key_extractor(ForwardedIpExtractor)
            .finish()
            .expect("Failed to init governor");
        let crud_routes_limited = crud_routes.layer(GovernorLayer::new(crud_governor));
        (stats_routes_limited, crud_routes_limited)
    } else {
        (stats_routes, crud_routes)
    };

    let app = Router::new()
        .merge(stats_routes)
        .merge(crud_routes)
        .with_state(pool);

    let app = if enable_cache {
        let cache: ResponseCache = Cache::builder()
            .max_capacity(CACHE_MAX_ITEMS)
            .time_to_live(Duration::from_secs(CACHE_TIMEOUT_SECONDS))
            .build();
        app.layer(middleware::from_fn_with_state(cache, caching_middleware))
    } else {
        app
    };

    let app = app.layer(middleware::from_fn(timer_middleware)).layer(cors);

    let addr = format!("{host}:{port}");
    println!("Server running on {addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Failed to bind listener");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("Failed to init server");
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    println!("Shutdown signal received, shutting down cleanly...");
}
