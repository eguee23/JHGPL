// Servidor central: recibe reportes de los agentes, gestiona usuarios, equipos, hoja de vida y tickets, y sirve el panel web.
// Uso: INVENTARIO_TOKEN=xxx [ADMIN_PASSWORD=yyy] inventario-server   (escucha en BIND, por defecto 0.0.0.0:8080)
use argon2::{
    password_hash::{rand_core::{OsRng, RngCore}, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use rusqlite::{params_from_iter, types::{Value as Sql, ValueRef}, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const SCHEMA: &str = "
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS machines (
    hostname TEXT PRIMARY KEY,
    data TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password TEXT NOT NULL,
    name TEXT NOT NULL,
    email TEXT,
    area TEXT,
    role TEXT NOT NULL DEFAULT 'usuario',
    active INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS sessions (
    token TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
CREATE TABLE IF NOT EXISTS assets (
    id INTEGER PRIMARY KEY,
    tag TEXT UNIQUE COLLATE NOCASE,
    type TEXT NOT NULL,
    brand TEXT, model TEXT, serial TEXT,
    hostname TEXT UNIQUE COLLATE NOCASE,
    status TEXT NOT NULL DEFAULT 'Activo',
    location TEXT,
    assigned_to INTEGER REFERENCES users(id),
    purchase_date TEXT, warranty_until TEXT, notes TEXT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY,
    asset_id INTEGER NOT NULL REFERENCES assets(id),
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    user_id INTEGER REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
CREATE TABLE IF NOT EXISTS tickets (
    id INTEGER PRIMARY KEY,
    asset_id INTEGER NOT NULL REFERENCES assets(id),
    title TEXT NOT NULL,
    description TEXT,
    priority TEXT NOT NULL DEFAULT 'Media',
    status TEXT NOT NULL DEFAULT 'Abierto',
    created_by INTEGER NOT NULL REFERENCES users(id),
    assigned_to INTEGER REFERENCES users(id),
    resolution TEXT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    closed_at TEXT);";

// Todo equipo que reporta el agente aparece como activo, para poder asignarlo y llevar su hoja de vida.
const BACKFILL: &str = "INSERT OR IGNORE INTO assets (type, hostname) SELECT 'Computador', hostname FROM machines m
    WHERE NOT EXISTS (SELECT 1 FROM assets a WHERE a.hostname = m.hostname)";

const ASSET_FIELDS: [&str; 12] = ["tag", "type", "brand", "model", "serial", "hostname", "status", "location",
    "assigned_to", "purchase_date", "warranty_until", "notes"];
const ASSET_STATUS: [&str; 4] = ["Activo", "En bodega", "En reparación", "Dado de baja"];
const TICKET_STATUS: [&str; 3] = ["Abierto", "En proceso", "Cerrado"];
const PRIORITY: [&str; 3] = ["Baja", "Media", "Alta"];
const ASSET_SELECT: &str = "SELECT a.*, u.name AS assigned_name, u.area AS assigned_area, m.updated_at AS last_report,
    json_extract(m.data, '$.security') AS security,
    (SELECT COUNT(*) FROM tickets t WHERE t.asset_id = a.id AND t.status != 'Cerrado') AS open_tickets
    FROM assets a LEFT JOIN users u ON u.id = a.assigned_to LEFT JOIN machines m ON a.hostname = m.hostname";

struct App {
    db: Mutex<Connection>,
    token: String,
}
type S = State<Arc<App>>;

#[derive(Debug)]
struct E(StatusCode);
impl From<StatusCode> for E {
    fn from(s: StatusCode) -> Self { E(s) }
}
impl From<rusqlite::Error> for E {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => E(StatusCode::CONFLICT), // código, serial o usuario repetido
            _ => { eprintln!("error de base de datos: {e}"); E(StatusCode::INTERNAL_SERVER_ERROR) }
        }
    }
}
impl IntoResponse for E {
    fn into_response(self) -> Response { self.0.into_response() }
}
type R<T> = Result<T, E>;
const BAD: E = E(StatusCode::BAD_REQUEST);
const FORBIDDEN: E = E(StatusCode::FORBIDDEN);

/// Ejecuta un SELECT y devuelve cada fila como objeto JSON con los nombres de columna.
fn query(db: &Connection, sql: &str, p: impl rusqlite::Params) -> rusqlite::Result<Vec<Value>> {
    let mut st = db.prepare(sql)?;
    let names: Vec<String> = st.column_names().into_iter().map(String::from).collect();
    let rows = st.query_map(p, |r| {
        let mut o = serde_json::Map::new();
        for (i, n) in names.iter().enumerate() {
            o.insert(n.clone(), match r.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(x) => x.into(),
                ValueRef::Real(x) => x.into(),
                ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into(),
            });
        }
        Ok(Value::Object(o))
    })?;
    rows.collect()
}

fn one(db: &Connection, sql: &str, p: impl rusqlite::Params) -> R<Value> {
    query(db, sql, p)?.pop().ok_or(E(StatusCode::NOT_FOUND))
}

/// Texto recortado y no vacío.
fn s(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::trim).filter(|t| !t.is_empty()).map(String::from)
}

fn pick(v: &Value, k: &str, allowed: &[&str]) -> R<String> {
    s(v, k).filter(|x| allowed.contains(&x.as_str())).ok_or(BAD)
}

fn hash(pw: &str) -> String {
    Argon2::default().hash_password(pw.as_bytes(), &SaltString::generate(&mut OsRng)).unwrap().to_string()
}

fn verify(pw: &str, h: &str) -> bool {
    PasswordHash::new(h).is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

fn password(v: &Value) -> R<Option<String>> {
    match v["password"].as_str().filter(|p| !p.is_empty()) {
        Some(p) if p.chars().count() < 8 => Err(BAD),
        p => Ok(p.map(String::from)),
    }
}

struct User {
    id: i64,
    admin: bool,
}

fn session(db: &Connection, h: &HeaderMap) -> R<User> {
    let t = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    db.query_row(
        "SELECT u.id, u.role FROM sessions s JOIN users u ON u.id = s.user_id
         WHERE s.token = ?1 AND u.active = 1 AND s.created_at > datetime('now', '-7 days')",
        [t.unwrap_or("")],
        |r| Ok(User { id: r.get(0)?, admin: r.get::<_, String>(1)? == "admin" }),
    )
    .map_err(|_| E(StatusCode::UNAUTHORIZED))
}

fn admin(db: &Connection, h: &HeaderMap) -> R<User> {
    session(db, h).and_then(|u| if u.admin { Ok(u) } else { Err(FORBIDDEN) })
}

fn log(db: &Connection, asset: i64, kind: &str, text: &str, user: i64) -> R<()> {
    db.execute("INSERT INTO events (asset_id, kind, text, user_id) VALUES (?1, ?2, ?3, ?4)", (asset, kind, text, user))?;
    Ok(())
}

/// Cambios que quedan en la hoja de vida al editar un equipo.
fn changes(old: &Value, new: &Value) -> Vec<String> {
    let show = |v: &Value| v.as_str().map(String::from).unwrap_or_else(|| "—".into());
    [("assigned_name", "Asignado a"), ("status", "Estado"), ("location", "Ubicación"), ("hostname", "Nombre de equipo")]
        .iter()
        .filter(|(k, _)| old[k] != new[k])
        .map(|(k, label)| format!("{label}: {} → {}", show(&old[k]), show(&new[k])))
        .collect()
}

// ---- agente ----

/// Programas (por nombre) que están en el reporte nuevo y no estaban en el anterior.
/// Sin reporte anterior, o si el anterior no traía programas, no se marca nada como nuevo.
fn new_programs(old: &Value, new: &Value) -> Vec<String> {
    let names = |v: &Value| -> Vec<String> {
        v["programs"].as_array().into_iter().flatten().filter_map(|p| p["name"].as_str().map(String::from)).collect()
    };
    let before = names(old);
    if before.is_empty() {
        return Vec::new();
    }
    new["programs"].as_array().into_iter().flatten()
        .filter(|p| p["name"].as_str().is_some_and(|n| !before.iter().any(|b| b == n)))
        .map(|p| format!("{} {}", p["name"].as_str().unwrap_or(""), p["version"].as_str().unwrap_or("")).trim().to_string())
        .collect()
}

fn valid_hostname(v: &Value) -> Option<&str> {
    v["hostname"].as_str().filter(|h| !h.is_empty() && h.len() <= 255)
}

async fn report(State(app): S, h: HeaderMap, Json(body): Json<Value>) -> R<StatusCode> {
    if h.get("x-token").map(|t| t.as_bytes()) != Some(app.token.as_bytes()) {
        return Err(E(StatusCode::UNAUTHORIZED));
    }
    let host = valid_hostname(&body).ok_or(BAD)?;
    let db = app.db.lock().unwrap();
    let old: Value = db
        .query_row("SELECT data FROM machines WHERE hostname = ?1", [host], |r| r.get::<_, String>(0))
        .optional()?
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or(Value::Null);
    db.execute(
        "INSERT INTO machines (hostname, data) VALUES (?1, ?2)
         ON CONFLICT(hostname) DO UPDATE SET data = excluded.data, updated_at = CURRENT_TIMESTAMP",
        (host, body.to_string()),
    )?;
    db.execute(BACKFILL, [])?;
    // Solo rellena lo vacío: lo que el administrador escribió a mano manda.
    db.execute("UPDATE assets SET brand = COALESCE(brand, ?2), model = COALESCE(model, ?3), serial = COALESCE(serial, ?4)
        WHERE hostname = ?1", (host, s(&body, "brand"), s(&body, "model"), s(&body, "serial")))?;
    let added = new_programs(&old, &body);
    if !added.is_empty() {
        let id: i64 = db.query_row("SELECT id FROM assets WHERE hostname = ?1", [host], |r| r.get(0))?;
        for p in added {
            db.execute("INSERT INTO events (asset_id, kind, text) VALUES (?1, 'Software', ?2)", (id, format!("Programa nuevo: {p}")))?;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- sesión y usuarios ----

async fn login(State(app): S, Json(b): Json<Value>) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    let row: Option<(i64, String)> = db
        .query_row("SELECT id, password FROM users WHERE username = ?1 AND active = 1",
            [b["username"].as_str().unwrap_or("")], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let id = row.filter(|(_, h)| verify(b["password"].as_str().unwrap_or(""), h)).ok_or(E(StatusCode::UNAUTHORIZED))?.0;
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    db.execute("DELETE FROM sessions WHERE created_at <= datetime('now', '-7 days')", [])?;
    db.execute("INSERT INTO sessions (token, user_id) VALUES (?1, ?2)", (&token, id))?;
    Ok(Json(json!({ "token": token })))
}

async fn logout(State(app): S, h: HeaderMap) -> R<StatusCode> {
    let t = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    app.db.lock().unwrap().execute("DELETE FROM sessions WHERE token = ?1", [t.unwrap_or("")])?;
    Ok(StatusCode::NO_CONTENT)
}

async fn me(State(app): S, h: HeaderMap) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    let u = session(&db, &h)?;
    Ok(Json(one(&db, "SELECT id, username, name, email, area, role FROM users WHERE id = ?1", [u.id])?))
}

async fn users(State(app): S, h: HeaderMap) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    admin(&db, &h)?;
    Ok(Json(query(&db, "SELECT id, username, name, email, area, role, active,
        (SELECT COUNT(*) FROM assets a WHERE a.assigned_to = users.id) AS assets FROM users ORDER BY name", [])?.into()))
}

fn user_fields(b: &Value) -> R<(String, Option<String>, Option<String>, String, bool)> {
    Ok((s(b, "name").ok_or(BAD)?, s(b, "email"), s(b, "area"), pick(b, "role", &["admin", "usuario"])?,
        b["active"].as_bool().unwrap_or(true)))
}

async fn create_user(State(app): S, h: HeaderMap, Json(b): Json<Value>) -> R<StatusCode> {
    let db = app.db.lock().unwrap();
    admin(&db, &h)?;
    let (name, email, area, role, active) = user_fields(&b)?;
    let pw = password(&b)?.ok_or(BAD)?;
    db.execute("INSERT INTO users (username, password, name, email, area, role, active) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (s(&b, "username").ok_or(BAD)?, hash(&pw), name, email, area, role, active))?;
    Ok(StatusCode::CREATED)
}

// El administrador edita todo; cada usuario solo puede cambiar su propia contraseña.
async fn update_user(State(app): S, h: HeaderMap, Path(id): Path<i64>, Json(b): Json<Value>) -> R<StatusCode> {
    let db = app.db.lock().unwrap();
    let me = session(&db, &h)?;
    if !me.admin && me.id != id {
        return Err(FORBIDDEN);
    }
    let pw = password(&b)?;
    if me.admin && b.get("name").is_some() {
        let (name, email, area, role, active) = user_fields(&b)?;
        if id == me.id && (role != "admin" || !active) {
            return Err(BAD); // evita que el administrador se quite el acceso a sí mismo
        }
        if db.execute("UPDATE users SET name = ?1, email = ?2, area = ?3, role = ?4, active = ?5 WHERE id = ?6",
            (name, email, area, role, active, id))? == 0 {
            return Err(E(StatusCode::NOT_FOUND));
        }
    }
    if let Some(pw) = pw {
        db.execute("UPDATE users SET password = ?1 WHERE id = ?2", (hash(&pw), id))?;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- equipos y hoja de vida ----

async fn assets(State(app): S, h: HeaderMap) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    let u = session(&db, &h)?;
    let sql = format!("{ASSET_SELECT} WHERE ?1 OR a.assigned_to = ?2 ORDER BY a.type, a.tag, a.hostname");
    Ok(Json(query(&db, &sql, (u.admin, u.id))?.into()))
}

fn asset_row(db: &Connection, id: i64) -> R<Value> {
    one(db, &format!("{ASSET_SELECT} WHERE a.id = ?1"), [id])
}

fn asset_params(b: &Value) -> R<Vec<Sql>> {
    s(b, "type").ok_or(BAD)?;
    pick(b, "status", &ASSET_STATUS)?;
    Ok(ASSET_FIELDS.iter().map(|f| match &b[*f] {
        Value::Number(n) => n.as_i64().map_or(Sql::Null, Sql::Integer),
        Value::String(t) if !t.trim().is_empty() => Sql::Text(t.trim().into()),
        _ => Sql::Null,
    }).collect())
}

async fn asset(State(app): S, h: HeaderMap, Path(id): Path<i64>) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    let u = session(&db, &h)?;
    let mut a = asset_row(&db, id)?;
    if !u.admin && a["assigned_to"].as_i64() != Some(u.id) {
        return Err(FORBIDDEN);
    }
    a["events"] = query(&db, "SELECT e.*, u.name AS user_name FROM events e LEFT JOIN users u ON u.id = e.user_id
        WHERE e.asset_id = ?1 ORDER BY e.id DESC", [id])?.into();
    a["tickets"] = query(&db, "SELECT * FROM tickets WHERE asset_id = ?1 ORDER BY id DESC", [id])?.into();
    a["agent"] = db
        .query_row("SELECT data FROM machines WHERE hostname = ?1 COLLATE NOCASE", [a["hostname"].as_str()], |r| r.get::<_, String>(0))
        .optional()?
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or(Value::Null);
    Ok(Json(a))
}

async fn create_asset(State(app): S, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    let u = admin(&db, &h)?;
    let p = asset_params(&b)?;
    let marks: Vec<String> = (1..=p.len()).map(|i| format!("?{i}")).collect();
    db.execute(&format!("INSERT INTO assets ({}) VALUES ({})", ASSET_FIELDS.join(", "), marks.join(", ")), params_from_iter(p))?;
    let id = db.last_insert_rowid();
    log(&db, id, "Alta", "Equipo registrado en el inventario", u.id)?;
    for c in changes(&json!({}), &asset_row(&db, id)?).iter().filter(|c| !c.ends_with("→ Activo")) {
        log(&db, id, "Cambio", c, u.id)?;
    }
    Ok(Json(json!({ "id": id })))
}

async fn update_asset(State(app): S, h: HeaderMap, Path(id): Path<i64>, Json(b): Json<Value>) -> R<StatusCode> {
    let db = app.db.lock().unwrap();
    let u = admin(&db, &h)?;
    let p = asset_params(&b)?;
    let old = asset_row(&db, id)?;
    let sets: Vec<String> = ASSET_FIELDS.iter().enumerate().map(|(i, f)| format!("{f} = ?{}", i + 1)).collect();
    let sql = format!("UPDATE assets SET {} WHERE id = ?{}", sets.join(", "), p.len() + 1);
    db.execute(&sql, params_from_iter(p.into_iter().chain([Sql::Integer(id)])))?;
    for c in changes(&old, &asset_row(&db, id)?) {
        log(&db, id, "Cambio", &c, u.id)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Borra el equipo con su historial, tickets y último reporte (si el reporte quedara, BACKFILL volvería a crear el equipo).
fn remove_asset(db: &Connection, id: i64) -> R<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute("DELETE FROM machines WHERE hostname = (SELECT hostname FROM assets WHERE id = ?1) COLLATE NOCASE", [id])?;
    tx.execute("DELETE FROM events WHERE asset_id = ?1", [id])?;
    tx.execute("DELETE FROM tickets WHERE asset_id = ?1", [id])?;
    if tx.execute("DELETE FROM assets WHERE id = ?1", [id])? == 0 {
        return Err(E(StatusCode::NOT_FOUND));
    }
    Ok(tx.commit()?)
}

async fn delete_asset(State(app): S, h: HeaderMap, Path(id): Path<i64>) -> R<StatusCode> {
    let db = app.db.lock().unwrap();
    admin(&db, &h)?;
    remove_asset(&db, id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_event(State(app): S, h: HeaderMap, Path(id): Path<i64>, Json(b): Json<Value>) -> R<StatusCode> {
    let db = app.db.lock().unwrap();
    let u = admin(&db, &h)?;
    asset_row(&db, id)?;
    log(&db, id, &pick(&b, "kind", &["Nota", "Mantenimiento", "Reparación", "Actualización", "Préstamo"])?, &s(&b, "text").ok_or(BAD)?, u.id)?;
    Ok(StatusCode::CREATED)
}

async fn software(State(app): S, h: HeaderMap) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    admin(&db, &h)?;
    Ok(Json(query(&db, "SELECT e.text, e.created_at, a.id AS asset_id, a.tag, a.hostname FROM events e JOIN assets a ON a.id = e.asset_id
        WHERE e.kind = 'Software' AND e.created_at > datetime('now', '-30 days') ORDER BY e.id DESC LIMIT 200", [])?.into()))
}

// ---- tickets ----

async fn tickets(State(app): S, h: HeaderMap) -> R<Json<Value>> {
    let db = app.db.lock().unwrap();
    let u = session(&db, &h)?;
    Ok(Json(query(&db, "SELECT t.*, a.tag, a.type, a.brand, a.model, a.hostname, c.name AS created_name, x.name AS assigned_name
        FROM tickets t JOIN assets a ON a.id = t.asset_id
        LEFT JOIN users c ON c.id = t.created_by LEFT JOIN users x ON x.id = t.assigned_to
        WHERE ?1 OR t.created_by = ?2 OR a.assigned_to = ?2
        ORDER BY t.status = 'Cerrado', t.id DESC", (u.admin, u.id))?.into()))
}

async fn create_ticket(State(app): S, h: HeaderMap, Json(b): Json<Value>) -> R<StatusCode> {
    let db = app.db.lock().unwrap();
    let u = session(&db, &h)?;
    let asset_id = b["asset_id"].as_i64().ok_or(BAD)?;
    if !u.admin && asset_row(&db, asset_id)?["assigned_to"].as_i64() != Some(u.id) {
        return Err(FORBIDDEN);
    }
    let title = s(&b, "title").ok_or(BAD)?;
    db.execute("INSERT INTO tickets (asset_id, title, description, priority, created_by) VALUES (?1, ?2, ?3, ?4, ?5)",
        (asset_id, &title, s(&b, "description"), pick(&b, "priority", &PRIORITY)?, u.id))?;
    log(&db, asset_id, "Ticket", &format!("Ticket #{} abierto: {title}", db.last_insert_rowid()), u.id)?;
    Ok(StatusCode::CREATED)
}

async fn update_ticket(State(app): S, h: HeaderMap, Path(id): Path<i64>, Json(b): Json<Value>) -> R<StatusCode> {
    let db = app.db.lock().unwrap();
    let u = admin(&db, &h)?;
    let old = one(&db, "SELECT asset_id, status FROM tickets WHERE id = ?1", [id])?;
    let status = pick(&b, "status", &TICKET_STATUS)?;
    let resolution = s(&b, "resolution");
    db.execute("UPDATE tickets SET status = ?1, priority = ?2, assigned_to = ?3, resolution = ?4,
        closed_at = CASE WHEN ?1 = 'Cerrado' THEN COALESCE(closed_at, CURRENT_TIMESTAMP) END WHERE id = ?5",
        (&status, pick(&b, "priority", &PRIORITY)?, b["assigned_to"].as_i64(), &resolution, id))?;
    if old["status"] != status.as_str() {
        let extra = resolution.filter(|_| status == "Cerrado").map(|r| format!(" — {r}")).unwrap_or_default();
        log(&db, old["asset_id"].as_i64().unwrap(), "Ticket", &format!("Ticket #{id}: {} → {status}{extra}", old["status"].as_str().unwrap_or("")), u.id)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn init(conn: &Connection, admin_password: Option<String>) {
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute(BACKFILL, []).unwrap();
    let admins: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE role = 'admin' AND active = 1", [], |r| r.get(0)).unwrap();
    if admins == 0 {
        let pw = admin_password.filter(|p| p.chars().count() >= 8)
            .expect("no hay administradores activos: define ADMIN_PASSWORD (mínimo 8 caracteres) para crear el usuario 'admin'");
        conn.execute("INSERT INTO users (username, password, name, role) VALUES ('admin', ?1, 'Administrador', 'admin')", [hash(&pw)]).unwrap();
        println!("usuario 'admin' creado");
    }
}

#[tokio::main]
async fn main() {
    let token = std::env::var("INVENTARIO_TOKEN").expect("falta INVENTARIO_TOKEN");
    let conn = Connection::open("inventario.db").expect("no se pudo abrir inventario.db");
    init(&conn, std::env::var("ADMIN_PASSWORD").ok());
    let app = Arc::new(App { db: Mutex::new(conn), token });
    let router = Router::new()
        .route("/", get(|| async { Html(include_str!("../index.html")) }))
        .route("/api/report", post(report))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me))
        .route("/api/users", get(users).post(create_user))
        .route("/api/users/{id}", put(update_user))
        .route("/api/assets", get(assets).post(create_asset))
        .route("/api/assets/{id}", get(asset).put(update_asset).delete(delete_asset))
        .route("/api/assets/{id}/events", post(create_event))
        .route("/api/software", get(software))
        .route("/api/tickets", get(tickets).post(create_ticket))
        .route("/api/tickets/{id}", put(update_ticket))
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

    #[test]
    fn passwords() {
        let h = hash("secreto123");
        assert!(verify("secreto123", &h));
        assert!(!verify("otra-cosa", &h));
        assert!(!verify("secreto123", "no-es-hash"));
        assert!(password(&json!({"password": "corta"})).is_err());
        assert_eq!(password(&json!({})).ok(), Some(None));
    }

    #[test]
    fn deleted_asset_does_not_come_back() {
        let db = Connection::open_in_memory().unwrap();
        init(&db, Some("admin-pass".into()));
        db.execute_batch("INSERT INTO assets (id, type, hostname) VALUES (1, 'Portátil', 'pc-01'), (2, 'Portátil', 'pc-02'), (3, 'Mouse', NULL);
            INSERT INTO machines (hostname, data) VALUES ('PC-01', '{}'), ('PC-02', '{}');
            INSERT INTO events (asset_id, kind, text) VALUES (1, 'Nota', 'x'), (2, 'Nota', 'x');
            INSERT INTO tickets (asset_id, title, created_by) VALUES (1, 'x', 1), (2, 'x', 1);").unwrap();
        remove_asset(&db, 1).unwrap();
        remove_asset(&db, 3).unwrap(); // sin agente
        assert_eq!(remove_asset(&db, 1).unwrap_err().0, StatusCode::NOT_FOUND);
        db.execute(BACKFILL, []).unwrap();
        for t in ["assets", "machines", "events", "tickets"] {
            let n: i64 = db.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0)).unwrap();
            assert_eq!(n, 1, "en {t} solo queda lo de pc-02");
        }
    }

    #[test]
    fn schema_backfill_and_history() {
        let db = Connection::open_in_memory().unwrap();
        init(&db, Some("admin-pass".into()));
        init(&db, None); // segundo arranque: ya hay admin, no pide contraseña
        db.execute("INSERT INTO machines (hostname, data) VALUES ('PC-01', '{}')", []).unwrap();
        db.execute("INSERT INTO assets (type, hostname) VALUES ('Portátil', 'pc-02')", []).unwrap();
        db.execute("INSERT INTO machines (hostname, data) VALUES ('PC-02', '{}')", []).unwrap();
        db.execute(BACKFILL, []).unwrap();
        db.execute(BACKFILL, []).unwrap();
        let rows = query(&db, &format!("{ASSET_SELECT} ORDER BY a.id"), []).unwrap();
        assert_eq!(rows.len(), 2, "pc-02 ya existía (sin distinguir mayúsculas) y PC-01 se crea una sola vez");
        assert!(rows.iter().all(|r| r["last_report"].is_string()));

        let old = json!({"assigned_name": null, "status": "Activo", "location": "Bodega"});
        let new = json!({"assigned_name": "Ana", "status": "Activo", "location": "Bodega"});
        assert_eq!(changes(&old, &new), vec!["Asignado a: — → Ana"]);

        let p = |names: &[&str]| json!({"programs": names.iter().map(|n| json!({"name": n, "version": "1"})).collect::<Vec<_>>()});
        assert_eq!(new_programs(&p(&["Chrome", "Zoom"]), &p(&["Chrome", "Zoom", "AnyDesk"])), vec!["AnyDesk 1"]);
        assert!(new_programs(&Value::Null, &p(&["Chrome"])).is_empty(), "primer reporte: nada es nuevo");
        assert!(new_programs(&p(&["Chrome"]), &p(&[])).is_empty());

        assert!(asset_params(&json!({"type": "Mouse", "status": "Roto"})).is_err());
        let p = asset_params(&json!({"type": " Mouse ", "status": "Activo", "assigned_to": 1, "tag": ""})).unwrap();
        assert_eq!(p[1], Sql::Text("Mouse".into()));
        assert_eq!(p[0], Sql::Null);
        assert_eq!(p[8], Sql::Integer(1));
    }
}
