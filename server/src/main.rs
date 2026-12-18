// Servidor central: recibe reportes de los agentes, los guarda en SQLite y sirve el panel web.
// Uso: INVENTARIO_TOKEN=xxx inventario-server   (escucha en BIND, por defecto 0.0.0.0:8080)
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Html,
    routing::{get, post},
    Json, Router,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct App {
    db: Mutex<Connection>,
    token: String,
}
type S = State<Arc<App>>;

fn authorized(app: &App, h: &HeaderMap) -> Result<(), StatusCode> {
    match h.get("x-token") {
        Some(t) if t.as_bytes() == app.token.as_bytes() => Ok(()),
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

fn valid_hostname(v: &Value) -> Option<&str> {
    v["hostname"].as_str().filter(|h| !h.is_empty() && h.len() <= 255)
}

async fn report(State(app): S, h: HeaderMap, Json(body): Json<Value>) -> Result<StatusCode, StatusCode> {
    authorized(&app, &h)?;
    let host = valid_hostname(&body).ok_or(StatusCode::BAD_REQUEST)?;
    app.db.lock().unwrap()
        .execute(
            "INSERT INTO machines (hostname, data) VALUES (?1, ?2)
             ON CONFLICT(hostname) DO UPDATE SET data = excluded.data, updated_at = CURRENT_TIMESTAMP",
            (host, body.to_string()),
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn machines(State(app): S, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    authorized(&app, &h)?;
    let db = app.db.lock().unwrap();
    let mut st = db
        .prepare("SELECT data, updated_at FROM machines ORDER BY hostname")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rows: Vec<Value> = st
        .query_map([], |r| {
            let data: String = r.get(0)?;
            let mut v: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
            v["updated_at"] = json!(r.get::<_, String>(1)?);
            Ok(v)
        })
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .flatten()
        .collect();
    Ok(Json(Value::Array(rows)))
}

#[tokio::main]
async fn main() {
    let token = std::env::var("INVENTARIO_TOKEN").expect("falta INVENTARIO_TOKEN");
    let conn = Connection::open("inventario.db").expect("no se pudo abrir inventario.db");
    conn.execute(
        "CREATE TABLE IF NOT EXISTS machines (
            hostname TEXT PRIMARY KEY,
            data TEXT NOT NULL,
            updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
        [],
    )
    .unwrap();
    let app = Arc::new(App { db: Mutex::new(conn), token });
    let router = Router::new()
        .route("/", get(|| async { Html(include_str!("../index.html")) }))
        .route("/api/report", post(report))
        .route("/api/machines", get(machines))
        .with_state(app);
    let bind = std::env::var("BIND").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let listener = tokio::net::TcpListener::bind(&bind).await.unwrap();
    println!("escuchando en http://{bind}");
    axum::serve(listener, router).await.unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hostname_validation() {
        assert_eq!(valid_hostname(&json!({"hostname": "pc-01"})), Some("pc-01"));
        assert_eq!(valid_hostname(&json!({"hostname": ""})), None);
        assert_eq!(valid_hostname(&json!({"hostname": 5})), None);
        assert_eq!(valid_hostname(&json!({})), None);
        assert_eq!(valid_hostname(&json!({"hostname": "x".repeat(256)})), None);
    }
}
