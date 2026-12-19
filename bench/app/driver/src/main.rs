// Deterministic mixed-request load driver for the complete-stack app
// benchmark. Standalone and runtime-neutral: one HTTP/1.1 keep-alive
// connection per worker, fixed request count per worker, validated status and
// response fields, per-scenario latency vectors, and an expected final DB
// state for the verifier after the run.

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

const USERS: i64 = 200;
const ITEMS: i64 = 40_000;
const STABLE_ID: i64 = 201;
const SLOT_BASE: i64 = 401;
const SLOT_STRIDE: i64 = 200;
const MAX_OPEN: usize = 8;

const WEIGHTED: &[(&str, u32)] = &[
    ("list", 12),
    ("search", 10),
    ("detail_stable", 7),
    ("me", 6),
    ("create", 6),
    ("update_open", 5),
    ("detail_open", 4),
    ("update_slot", 5),
    ("delete_open", 5),
    ("login_valid", 2),
    ("login_wrong_password", 2),
    ("login_unknown_user", 1),
    ("me_missing_token", 3),
    ("me_invalid_token", 3),
    ("me_expired_token", 3),
    ("login_invalid_body", 2),
    ("health", 6),
    ("bad_query", 4),
    ("bad_param", 3),
    ("missing_item", 3),
    ("create_missing_title", 3),
    ("patch_empty", 2),
    ("malformed_json", 3),
];

// Read-only paths for the discarded warmup; no writes, same routes and
// validation/crypto paths the measured mix exercises.
const WARMUP_CYCLE: &[&str] = &[
    "list",
    "search",
    "detail_stable",
    "me",
    "health",
    "login_valid",
    "login_wrong_password",
    "me_missing_token",
    "bad_query",
    "missing_item",
    "list",
    "search",
    "detail_stable",
    "me",
    "health",
    "login_valid",
    "me_invalid_token",
    "bad_param",
    "patch_empty",
    "health",
];

struct Config {
    port: u16,
    concurrency: usize,
    requests: u64,
    warmup: u64,
    seed: u64,
    mode: String,
    server_pid: Option<u32>,
    username: String,
    password: String,
    expired_token: String,
    expected_path: Option<String>,
}

impl Config {
    fn from_env() -> Result<Self, String> {
        let port = env::var("BENCH_PORT")
            .unwrap_or_else(|_| "3000".into())
            .parse::<u16>()
            .map_err(|e| format!("bad BENCH_PORT: {e}"))?;
        let concurrency = env::var("APP_CONCURRENCY")
            .unwrap_or_else(|_| "32".into())
            .parse::<usize>()
            .map_err(|e| format!("bad APP_CONCURRENCY: {e}"))?;
        if concurrency == 0 || concurrency > 128 {
            return Err("APP_CONCURRENCY must be 1..=128".into());
        }
        let requests = env::var("APP_REQUESTS")
            .unwrap_or_else(|_| "12000".into())
            .parse::<u64>()
            .map_err(|e| format!("bad APP_REQUESTS: {e}"))?;
        if requests == 0 {
            return Err("APP_REQUESTS must be > 0".into());
        }
        let warmup = env::var("APP_WARMUP")
            .unwrap_or_else(|_| "1000".into())
            .parse::<u64>()
            .map_err(|e| format!("bad APP_WARMUP: {e}"))?;
        let seed = env::var("APP_SEED")
            .unwrap_or_else(|_| "20261219".into())
            .parse::<u64>()
            .map_err(|e| format!("bad APP_SEED: {e}"))?;
        let mode = env::var("APP_MODE").unwrap_or_else(|_| "measure".into());
        if !matches!(mode.as_str(), "warmup" | "measure") {
            return Err(format!("APP_MODE must be warmup or measure, got {mode:?}"));
        }
        let server_pid = match env::var("APP_SERVER_PID") {
            Ok(v) if !v.is_empty() => Some(
                v.parse::<u32>()
                    .map_err(|e| format!("bad APP_SERVER_PID: {e}"))?,
            ),
            _ => None,
        };
        Ok(Self {
            port,
            concurrency,
            requests,
            warmup,
            seed,
            mode,
            server_pid,
            username: env::var("APP_USERNAME").unwrap_or_else(|_| "user1".into()),
            password: env::var("APP_PASSWORD").unwrap_or_else(|_| "bench-password-1".into()),
            expired_token: env::var("APP_EXPIRED_JWT")
                .unwrap_or_else(|_| "expired.token.missing".into()),
            expected_path: env::var("APP_EXPECTED").ok(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ExpectedRow {
    id: i64,
    user_id: i64,
    title: String,
    body: String,
    priority: i64,
}

#[derive(Serialize)]
struct ExpectedState {
    items_count: i64,
    priority_sum: i64,
    audit_actions: BTreeMap<String, u64>,
    rows: Vec<ExpectedRow>,
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9e3779b97f4a7c15 } else { seed })
    }
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % (n as u64)) as usize
    }
}

fn choose(rng: &mut Rng) -> &'static str {
    let mut pick = (rng.next() % 100) as u32;
    for (name, weight) in WEIGHTED {
        if pick < *weight {
            return name;
        }
        pick -= *weight;
    }
    "health"
}

type Sender = http1::SendRequest<Full<Bytes>>;

async fn connect(port: u16) -> Result<(Sender, tokio::task::JoinHandle<()>), String> {
    let stream = tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| "connect timed out".to_string())?
    .map_err(|e| format!("connect: {e}"))?;
    let _ = stream.set_nodelay(true);
    let (sender, conn) = tokio::time::timeout(
        Duration::from_secs(5),
        http1::handshake(TokioIo::new(stream)),
    )
    .await
    .map_err(|_| "handshake timed out".to_string())?
    .map_err(|e| format!("handshake: {e}"))?;
    let handle = tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok((sender, handle))
}

async fn send_request(
    sender: &mut Sender,
    port: u16,
    method: &str,
    path: &str,
    auth: Option<&str>,
    body: Option<&str>,
) -> Result<(StatusCode, Bytes), String> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", format!("127.0.0.1:{port}"))
        .header("accept", "application/json")
        .header("user-agent", "esrun-app-bench-driver/1");
    if let Some(token) = auth {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(text) => {
            builder = builder.header("content-type", "application/json");
            Full::new(Bytes::from(text.to_owned()))
        }
        None => Full::new(Bytes::new()),
    };
    let req = builder
        .body(body)
        .map_err(|e| format!("build request: {e}"))?;

    let exchange = async {
        sender
            .ready()
            .await
            .map_err(|e| format!("connection not ready: {e}"))?;
        let resp = sender
            .send_request(req)
            .await
            .map_err(|e| format!("send: {e}"))?;
        let status = resp.status();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| format!("read body: {e}"))?
            .to_bytes();
        Ok::<(StatusCode, Bytes), String>((status, bytes))
    };
    tokio::time::timeout(Duration::from_secs(10), exchange)
        .await
        .map_err(|_| "request timed out".to_string())?
}

fn expect_status(status: StatusCode, want: u16, ctx: &str) -> Result<(), String> {
    if status.as_u16() != want {
        return Err(format!("{ctx}: status {}, expected {want}", status.as_u16()));
    }
    Ok(())
}

fn parse_json(body: &Bytes, ctx: &str) -> Result<Value, String> {
    serde_json::from_slice(body).map_err(|e| format!("{ctx}: invalid JSON: {e}"))
}

fn check_error(body: &Bytes, ctx: &str, code: &str) -> Result<(), String> {
    let v = parse_json(body, ctx)?;
    if v.get("error").and_then(Value::as_str) != Some(code) {
        return Err(format!("{ctx}: body {:?}, expected error {code}", String::from_utf8_lossy(body)));
    }
    Ok(())
}

fn check_validation(body: &Bytes, ctx: &str, path: Option<&str>) -> Result<(), String> {
    let v = parse_json(body, ctx)?;
    if v.get("error").and_then(Value::as_str) != Some("invalid_request") {
        return Err(format!("{ctx}: missing invalid_request: {:?}", String::from_utf8_lossy(body)));
    }
    let issues = v
        .get("issues")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{ctx}: missing issues array"))?;
    if issues.is_empty() {
        return Err(format!("{ctx}: empty issues array"));
    }
    if let Some(want) = path {
        let found = issues.iter().any(|issue| {
            issue.get("path").and_then(Value::as_str) == Some(want)
                && issue.get("code").and_then(Value::as_str).is_some()
        });
        if !found {
            return Err(format!(
                "{ctx}: no issue at path {want:?} in {:?}",
                String::from_utf8_lossy(body)
            ));
        }
    }
    Ok(())
}

fn row_from_value(v: &Value, ctx: &str) -> Result<ExpectedRow, String> {
    let id = v.get("id").and_then(Value::as_i64).ok_or_else(|| format!("{ctx}: id"))?;
    let user_id = v
        .get("user_id")
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{ctx}: user_id"))?;
    let title = v
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{ctx}: title"))?
        .to_owned();
    let body = v
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{ctx}: body"))?
        .to_owned();
    let priority = v
        .get("priority")
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{ctx}: priority"))?;
    if id <= 0 || user_id <= 0 || !(0..=5).contains(&priority) {
        return Err(format!("{ctx}: row out of range: id={id} user={user_id} priority={priority}"));
    }
    Ok(ExpectedRow { id, user_id, title, body, priority })
}

fn check_row(body: &Bytes, ctx: &str, want: &ExpectedRow) -> Result<(), String> {
    let v = parse_json(body, ctx)?;
    let got = row_from_value(&v, ctx)?;
    if &got != want {
        return Err(format!("{ctx}: got {got:?}, expected {want:?}"));
    }
    Ok(())
}

fn seed_row(id: i64) -> ExpectedRow {
    ExpectedRow {
        id,
        user_id: ((id - 1) % USERS) + 1,
        title: format!("item-{id:07}"),
        body: format!("seeded body {id}"),
        priority: id % 6,
    }
}

fn validate_list(body: &Bytes, ctx: &str, limit: i64, offset: i64, q: Option<&str>) -> Result<(), String> {
    let v = parse_json(body, ctx)?;
    if v.get("limit").and_then(Value::as_i64) != Some(limit) {
        return Err(format!("{ctx}: wrong limit"));
    }
    if v.get("offset").and_then(Value::as_i64) != Some(offset) {
        return Err(format!("{ctx}: wrong offset"));
    }
    let total = v
        .get("total")
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{ctx}: missing total"))?;
    if total < 0 {
        return Err(format!("{ctx}: negative total"));
    }
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{ctx}: missing items"))?;
    if items.len() as i64 > limit {
        return Err(format!("{ctx}: more than limit items"));
    }
    for item in items {
        let row = row_from_value(item, ctx)?;
        if row.user_id != 1 {
            return Err(format!("{ctx}: item {} not owned by user1", row.id));
        }
        if let Some(prefix) = q {
            if !row.title.starts_with(prefix) {
                return Err(format!("{ctx}: title {:?} does not start with {prefix:?}", row.title));
            }
        }
    }
    if items.len() as i64 > total {
        return Err(format!("{ctx}: returned items exceed total"));
    }
    Ok(())
}

fn fnv_update(hash: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *hash ^= *b as u64;
        *hash = hash.wrapping_mul(0x100000001b3);
    }
    *hash ^= 0xff;
    *hash = hash.wrapping_mul(0x100000001b3);
}

fn check_login(body: &Bytes, ctx: &str) -> Result<String, String> {
    let v = parse_json(body, ctx)?;
    let token = v
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{ctx}: missing token"))?;
    if token.split('.').count() != 3 {
        return Err(format!("{ctx}: token is not JWT-shaped"));
    }
    if v.get("token_type").and_then(Value::as_str) != Some("Bearer") {
        return Err(format!("{ctx}: wrong token_type"));
    }
    if v.get("expires_in").and_then(Value::as_i64) != Some(3600) {
        return Err(format!("{ctx}: wrong expires_in"));
    }
    let user = v
        .get("user")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{ctx}: missing user"))?;
    if user.get("id").and_then(Value::as_i64) != Some(1)
        || user.get("username").and_then(Value::as_str) != Some("user1")
    {
        return Err(format!("{ctx}: wrong user object"));
    }
    Ok(token.to_owned())
}

fn check_me(body: &Bytes, ctx: &str) -> Result<(), String> {
    let v = parse_json(body, ctx)?;
    if v.get("id").and_then(Value::as_i64) != Some(1)
        || v.get("username").and_then(Value::as_str) != Some("user1")
    {
        return Err(format!("{ctx}: wrong /api/me body"));
    }
    Ok(())
}

fn check_health(body: &Bytes, ctx: &str) -> Result<(), String> {
    let v = parse_json(body, ctx)?;
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("{ctx}: health body {:?}", String::from_utf8_lossy(body)));
    }
    Ok(())
}

async fn run_plain_scenario(
    name: &str,
    sender: &mut Sender,
    cfg: &Config,
    token: &str,
) -> Result<(), String> {
    let port = cfg.port;
    match name {
        "health" => {
            let (s, b) = send_request(sender, port, "GET", "/health", None, None).await?;
            expect_status(s, 200, name)?;
            check_health(&b, name)?;
        }
        "login_valid" => {
            let body = format!(
                "{{\"username\":\"{}\",\"password\":\"{}\"}}",
                cfg.username, cfg.password
            );
            let (s, b) =
                send_request(sender, port, "POST", "/auth/login", None, Some(&body)).await?;
            expect_status(s, 200, name)?;
            check_login(&b, name)?;
        }
        "login_wrong_password" => {
            let body = format!(
                "{{\"username\":\"{}\",\"password\":\"wrong-password\"}}",
                cfg.username
            );
            let (s, b) =
                send_request(sender, port, "POST", "/auth/login", None, Some(&body)).await?;
            expect_status(s, 401, name)?;
            check_error(&b, name, "invalid_credentials")?;
        }
        "login_unknown_user" => {
            let body = "{\"username\":\"no-such-user\",\"password\":\"bench-password-1\"}";
            let (s, b) =
                send_request(sender, port, "POST", "/auth/login", None, Some(body)).await?;
            expect_status(s, 401, name)?;
            check_error(&b, name, "invalid_credentials")?;
        }
        "login_invalid_body" => {
            let body = format!("{{\"username\":\"{}\"}}", cfg.username);
            let (s, b) =
                send_request(sender, port, "POST", "/auth/login", None, Some(&body)).await?;
            expect_status(s, 400, name)?;
            check_validation(&b, name, Some("password"))?;
        }
        "me" => {
            let (s, b) = send_request(sender, port, "GET", "/api/me", Some(token), None).await?;
            expect_status(s, 200, name)?;
            check_me(&b, name)?;
        }
        "me_missing_token" => {
            let (s, b) = send_request(sender, port, "GET", "/api/me", None, None).await?;
            expect_status(s, 401, name)?;
            check_error(&b, name, "unauthorized")?;
        }
        "me_invalid_token" => {
            let (s, b) =
                send_request(sender, port, "GET", "/api/me", Some("not.a.jwt"), None).await?;
            expect_status(s, 401, name)?;
            check_error(&b, name, "unauthorized")?;
        }
        "me_expired_token" => {
            let (s, b) = send_request(
                sender,
                port,
                "GET",
                "/api/me",
                Some(&cfg.expired_token),
                None,
            )
            .await?;
            expect_status(s, 401, name)?;
            check_error(&b, name, "unauthorized")?;
        }
        "list" => {
            let (s, b) = send_request(
                sender,
                port,
                "GET",
                "/api/items?limit=20&offset=0",
                Some(token),
                None,
            )
            .await?;
            expect_status(s, 200, name)?;
            validate_list(&b, name, 20, 0, None)?;
        }
        "search" => {
            let (s, b) = send_request(
                sender,
                port,
                "GET",
                "/api/items?limit=20&q=item-0000",
                Some(token),
                None,
            )
            .await?;
            expect_status(s, 200, name)?;
            validate_list(&b, name, 20, 0, Some("item-0000"))?;
        }
        "detail_stable" => {
            let (s, b) = send_request(
                sender,
                port,
                "GET",
                &format!("/api/items/{STABLE_ID}"),
                Some(token),
                None,
            )
            .await?;
            expect_status(s, 200, name)?;
            check_row(&b, name, &seed_row(STABLE_ID))?;
        }
        "bad_query" => {
            let (s, b) = send_request(
                sender,
                port,
                "GET",
                "/api/items?limit=0",
                Some(token),
                None,
            )
            .await?;
            expect_status(s, 400, name)?;
            check_validation(&b, name, Some("limit"))?;
        }
        "bad_param" => {
            let (s, b) = send_request(
                sender,
                port,
                "GET",
                "/api/items/not-a-number",
                Some(token),
                None,
            )
            .await?;
            expect_status(s, 400, name)?;
            check_validation(&b, name, Some("id"))?;
        }
        "missing_item" => {
            let (s, b) = send_request(
                sender,
                port,
                "GET",
                "/api/items/99999999",
                Some(token),
                None,
            )
            .await?;
            expect_status(s, 404, name)?;
            check_error(&b, name, "item_not_found")?;
        }
        "create_missing_title" => {
            let (s, b) = send_request(
                sender,
                port,
                "POST",
                "/api/items",
                Some(token),
                Some("{\"body\":\"no title\"}"),
            )
            .await?;
            expect_status(s, 400, name)?;
            check_validation(&b, name, Some("title"))?;
        }
        "patch_empty" => {
            let (s, b) = send_request(
                sender,
                port,
                "PATCH",
                &format!("/api/items/{STABLE_ID}"),
                Some(token),
                Some("{}"),
            )
            .await?;
            expect_status(s, 400, name)?;
            check_validation(&b, name, Some(""))?;
        }
        "malformed_json" => {
            let (s, b) = send_request(
                sender,
                port,
                "POST",
                "/api/items",
                Some(token),
                Some("{\"title\":"),
            )
            .await?;
            expect_status(s, 400, name)?;
            check_error(&b, name, "invalid_json")?;
        }
        other => return Err(format!("unknown plain scenario {other}")),
    }
    Ok(())
}

struct Worker {
    id: usize,
    rng: Rng,
    open: VecDeque<ExpectedRow>,
    seq: u64,
    slot_id: i64,
    slot_row: Option<ExpectedRow>,
    slot_priority: i64,
    priority_delta: i64,
    audit_create: u64,
    audit_update: u64,
    audit_delete: u64,
    latencies: BTreeMap<&'static str, Vec<u64>>,
    requests: u64,
}

impl Worker {
    fn new(id: usize, cfg: &Config) -> Self {
        let seed = cfg
            .seed
            .wrapping_add((id as u64 + 1).wrapping_mul(0x9e3779b97f4a7c15));
        let slot_id = SLOT_BASE + id as i64 * SLOT_STRIDE;
        Self {
            id,
            rng: Rng::new(seed),
            open: VecDeque::new(),
            seq: 0,
            slot_id,
            slot_row: None,
            slot_priority: slot_id % 6,
            priority_delta: 0,
            audit_create: 0,
            audit_update: 0,
            audit_delete: 0,
            latencies: BTreeMap::new(),
            requests: 0,
        }
    }

    fn record(&mut self, name: &'static str, micros: u64) {
        self.latencies.entry(name).or_default().push(micros);
        self.requests += 1;
    }

    async fn run(
        &mut self,
        count: u64,
        sender: &mut Sender,
        cfg: &Config,
        token: &str,
    ) -> Result<(), String> {
        for _ in 0..count {
            self.seq += 1;
            let mut name = choose(&mut self.rng);
            if matches!(name, "update_open" | "delete_open") && self.open.is_empty() {
                name = "update_slot";
            } else if name == "detail_open" && self.open.is_empty() {
                name = "detail_stable";
            } else if name == "create" && self.open.len() >= MAX_OPEN {
                name = "update_slot";
            }
            let started = Instant::now();
            self.execute(name, sender, cfg, token).await?;
            let micros = started.elapsed().as_micros() as u64;
            self.record(name, micros);
        }
        Ok(())
    }

    async fn execute(
        &mut self,
        name: &'static str,
        sender: &mut Sender,
        cfg: &Config,
        token: &str,
    ) -> Result<(), String> {
        let port = cfg.port;
        match name {
            "list" => {
                let offset = (self.rng.below(9) as i64) * 20;
                let sort = match self.rng.below(3) {
                    0 => "id",
                    1 => "title",
                    _ => "priority",
                };
                let path = format!("/api/items?limit=20&offset={offset}&sort={sort}");
                let (s, b) =
                    send_request(sender, port, "GET", &path, Some(token), None).await?;
                expect_status(s, 200, "list")?;
                validate_list(&b, "list", 20, offset, None)?;
            }
            "search" => {
                let q = match self.rng.below(3) {
                    0 => "item-0000",
                    1 => "item-0001",
                    _ => "item-0002",
                };
                let path = format!("/api/items?limit=20&q={q}");
                let (s, b) =
                    send_request(sender, port, "GET", &path, Some(token), None).await?;
                expect_status(s, 200, "search")?;
                validate_list(&b, "search", 20, 0, Some(q))?;
            }
            "detail_stable" => {
                let path = format!("/api/items/{STABLE_ID}");
                let (s, b) =
                    send_request(sender, port, "GET", &path, Some(token), None).await?;
                expect_status(s, 200, "detail_stable")?;
                check_row(&b, "detail_stable", &seed_row(STABLE_ID))?;
            }
            "detail_open" => {
                let idx = self.rng.below(self.open.len());
                let want = self.open[idx].clone();
                let path = format!("/api/items/{}", want.id);
                let (s, b) =
                    send_request(sender, port, "GET", &path, Some(token), None).await?;
                expect_status(s, 200, "detail_open")?;
                check_row(&b, "detail_open", &want)?;
            }
            "create" => {
                let title = format!("drv-{}-{}-{}", cfg.seed, self.id, self.seq);
                let body = format!("body-{}-{}", self.id, self.seq);
                let priority = (self.seq % 6) as i64;
                let payload = format!(
                    "{{\"title\":\"{title}\",\"body\":\"{body}\",\"priority\":{priority}}}"
                );
                let (s, b) = send_request(
                    sender,
                    port,
                    "POST",
                    "/api/items",
                    Some(token),
                    Some(&payload),
                )
                .await?;
                expect_status(s, 201, "create")?;
                let v = parse_json(&b, "create")?;
                let row = row_from_value(&v, "create")?;
                if row.user_id != 1 || row.title != title || row.body != body || row.priority != priority {
                    return Err(format!("create: unexpected row {row:?}"));
                }
                if row.id <= ITEMS {
                    return Err(format!("create: id {} not above seed range", row.id));
                }
                self.priority_delta += row.priority;
                self.audit_create += 1;
                self.open.push_back(row);
            }
            "update_open" => {
                let idx = self.rng.below(self.open.len());
                let newp = (self.seq % 6) as i64;
                let id = self.open[idx].id;
                let path = format!("/api/items/{id}");
                let payload = format!("{{\"priority\":{newp}}}");
                let (s, b) = send_request(
                    sender,
                    port,
                    "PATCH",
                    &path,
                    Some(token),
                    Some(&payload),
                )
                .await?;
                expect_status(s, 200, "update_open")?;
                let v = parse_json(&b, "update_open")?;
                let got = row_from_value(&v, "update_open")?;
                let oldp = self.open[idx].priority;
                let mut want = self.open[idx].clone();
                want.priority = newp;
                if got != want {
                    return Err(format!("update_open: got {got:?}, expected {want:?}"));
                }
                self.priority_delta += newp - oldp;
                self.open[idx] = want;
                self.audit_update += 1;
            }
            "update_slot" => {
                let title = format!("slot-{}-{}", self.id, self.seq);
                let body = format!("slot body {} #{}", self.id, self.seq);
                let priority = (self.seq % 6) as i64;
                let payload = format!(
                    "{{\"title\":\"{title}\",\"body\":\"{body}\",\"priority\":{priority}}}"
                );
                let path = format!("/api/items/{}", self.slot_id);
                let (s, b) = send_request(
                    sender,
                    port,
                    "PATCH",
                    &path,
                    Some(token),
                    Some(&payload),
                )
                .await?;
                expect_status(s, 200, "update_slot")?;
                let v = parse_json(&b, "update_slot")?;
                let got = row_from_value(&v, "update_slot")?;
                let want = ExpectedRow {
                    id: self.slot_id,
                    user_id: 1,
                    title,
                    body,
                    priority,
                };
                if got != want {
                    return Err(format!("update_slot: got {got:?}, expected {want:?}"));
                }
                self.priority_delta += priority - self.slot_priority;
                self.slot_priority = priority;
                self.slot_row = Some(want);
                self.audit_update += 1;
            }
            "delete_open" => {
                let idx = self.rng.below(self.open.len());
                let row = self.open.remove(idx).expect("open item");
                let path = format!("/api/items/{}", row.id);
                let (s, b) =
                    send_request(sender, port, "DELETE", &path, Some(token), None).await?;
                expect_status(s, 204, "delete_open")?;
                if !b.is_empty() {
                    return Err(format!("delete_open: non-empty 204 body ({})", b.len()));
                }
                self.priority_delta -= row.priority;
                self.audit_delete += 1;
            }
            "me" | "health" | "login_valid" | "login_wrong_password"
            | "login_unknown_user" | "login_invalid_body" | "me_missing_token"
            | "me_invalid_token" | "me_expired_token" | "bad_query" | "bad_param"
            | "missing_item" | "create_missing_title" | "patch_empty" | "malformed_json" => {
                run_plain_scenario(name, sender, cfg, token).await?;
            }
            other => return Err(format!("unknown scenario {other}")),
        }
        Ok(())
    }
}

struct WorkerResult {
    worker: usize,
    requests: u64,
    open: Vec<ExpectedRow>,
    slot_row: Option<ExpectedRow>,
    priority_delta: i64,
    audit_create: u64,
    audit_update: u64,
    audit_delete: u64,
    latencies: BTreeMap<&'static str, Vec<u64>>,
}

struct Totals {
    requests: u64,
    open_rows: Vec<ExpectedRow>,
    slot_rows: Vec<ExpectedRow>,
    priority_delta: i64,
    audit_create: u64,
    audit_update: u64,
    audit_delete: u64,
    latencies: BTreeMap<&'static str, Vec<u64>>,
}

fn merge_result(totals: &mut Totals, wr: WorkerResult) -> Result<(), String> {
    totals.requests += wr.requests;
    totals.open_rows.extend(wr.open);
    if let Some(row) = wr.slot_row {
        totals.slot_rows.push(row);
    }
    totals.priority_delta += wr.priority_delta;
    totals.audit_create += wr.audit_create;
    totals.audit_update += wr.audit_update;
    totals.audit_delete += wr.audit_delete;
    for (name, mut samples) in wr.latencies {
        totals.latencies.entry(name).or_default().append(&mut samples);
    }
    let _ = wr.worker;
    Ok(())
}

fn percentile_ms(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (((p / 100.0) * sorted.len() as f64).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx] as f64 / 1000.0
}

fn rounded(v: f64, digits: i32) -> f64 {
    let factor = 10_f64.powi(digits);
    (v * factor).round() / factor
}

fn clock_ticks_per_sec() -> f64 {
    // _SC_CLK_TCK = 2 on Linux.
    unsafe extern "C" {
        fn sysconf(name: i32) -> i64;
    }
    let v = unsafe { sysconf(2) };
    if v > 0 { v as f64 } else { 100.0 }
}

fn parse_cpu_ticks(stat: &str) -> Option<u64> {
    let after = stat.rfind(')')?;
    let rest = stat.get(after + 2..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // Fields after comm start at state (field 3); utime is field 14, stime 15.
    let utime = fields.get(11)?.parse::<u64>().ok()?;
    let stime = fields.get(12)?.parse::<u64>().ok()?;
    Some(utime + stime)
}

fn self_cpu_ticks() -> u64 {
    let Ok(stat) = fs::read_to_string("/proc/self/stat") else {
        return 0;
    };
    parse_cpu_ticks(&stat).unwrap_or(0)
}

fn pid_cpu_ticks(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_cpu_ticks(&stat)
}

async fn warmup_worker(
    cfg: Arc<Config>,
    token: String,
    worker: usize,
    count: u64,
) -> Result<(), String> {
    let (mut sender, _conn) = connect(cfg.port).await.map_err(|e| format!("warmup w{worker}: {e}"))?;
    for i in 0..count {
        let name = WARMUP_CYCLE[((worker as u64 + i) as usize) % WARMUP_CYCLE.len()];
        run_plain_scenario(name, &mut sender, &cfg, &token)
            .await
            .map_err(|e| format!("warmup w{worker} {name}: {e}"))?;
    }
    Ok(())
}

async fn parity_probe(cfg: &Config) -> Result<(String, String), String> {
    let mut sender = connect(cfg.port).await.map_err(|e| format!("probe connect: {e}"))?.0;
    let mut hash = 0xcbf29ce484222325u64;
    let mut probe = |tag: &str, body: &[u8]| -> Result<(), String> {
        fnv_update(&mut hash, tag.as_bytes());
        fnv_update(&mut hash, body);
        Ok(())
    };

    let (s, b) = send_request(&mut sender, cfg.port, "GET", "/health", None, None).await?;
    expect_status(s, 200, "probe health")?;
    check_health(&b, "probe health")?;
    probe("health", &b)?;

    let login_body = format!(
        "{{\"username\":\"{}\",\"password\":\"{}\"}}",
        cfg.username, cfg.password
    );
    let (s, b) = send_request(
        &mut sender,
        cfg.port,
        "POST",
        "/auth/login",
        None,
        Some(&login_body),
    )
    .await?;
    expect_status(s, 200, "probe login")?;
    let token = check_login(&b, "probe login")?;

    let probes: &[(&str, &str)] = &[
        ("me", "/api/me"),
        ("list", "/api/items?limit=20&offset=0"),
        ("search", "/api/items?limit=20&q=item-0000"),
        ("detail", "/api/items/201"),
    ];
    for (tag, path) in probes {
        let (s, b) = send_request(&mut sender, cfg.port, "GET", path, Some(&token), None).await?;
        expect_status(s, 200, tag)?;
        match *tag {
            "me" => check_me(&b, tag)?,
            "list" => validate_list(&b, tag, 20, 0, None)?,
            "search" => validate_list(&b, tag, 20, 0, Some("item-0000"))?,
            "detail" => check_row(&b, tag, &seed_row(STABLE_ID))?,
            _ => {}
        }
        probe(tag, &b)?;
    }

    let (s, b) = send_request(
        &mut sender,
        cfg.port,
        "GET",
        "/api/items?limit=0",
        Some(&token),
        None,
    )
    .await?;
    expect_status(s, 400, "probe bad_query")?;
    check_validation(&b, "probe bad_query", Some("limit"))?;
    probe("bad_query", &b)?;

    let (s, b) = send_request(
        &mut sender,
        cfg.port,
        "GET",
        "/api/items/not-a-number",
        Some(&token),
        None,
    )
    .await?;
    expect_status(s, 400, "probe bad_param")?;
    check_validation(&b, "probe bad_param", Some("id"))?;
    probe("bad_param", &b)?;

    let (s, b) = send_request(
        &mut sender,
        cfg.port,
        "POST",
        "/auth/login",
        None,
        Some(&format!("{{\"username\":\"{}\",\"password\":\"wrong\"}}", cfg.username)),
    )
    .await?;
    expect_status(s, 401, "probe bad_login")?;
    check_error(&b, "probe bad_login", "invalid_credentials")?;
    probe("bad_login", &b)?;

    let (s, b) = send_request(&mut sender, cfg.port, "GET", "/api/me", None, None).await?;
    expect_status(s, 401, "probe noauth")?;
    check_error(&b, "probe noauth", "unauthorized")?;
    probe("noauth", &b)?;

    Ok((token, format!("{hash:016x}")))
}

async fn run() -> Result<(), String> {
    let cfg = Arc::new(Config::from_env()?);
    let concurrency = cfg.concurrency;
    let (token, parity) = parity_probe(&cfg).await?;

    // Discarded warmup: read-only requests on fresh connections.
    let warmup_base = cfg.warmup / concurrency as u64;
    let warmup_rem = cfg.warmup % concurrency as u64;
    let mut warmup_set: JoinSet<Result<(), String>> = JoinSet::new();
    for w in 0..concurrency {
        let count = warmup_base + if (w as u64) < warmup_rem { 1 } else { 0 };
        if count == 0 {
            continue;
        }
        let cfg = Arc::clone(&cfg);
        let token = token.clone();
        warmup_set.spawn(async move { warmup_worker(cfg, token, w, count).await });
    }
    while let Some(res) = warmup_set.join_next().await {
        res.map_err(|e| format!("warmup task: {e}"))??;
    }
    if cfg.mode == "warmup" {
        return Ok(());
    }

    // Measured workers connect first, then wait for a single start signal so
    // connection setup is outside the timed window.
    let (ready_tx, mut ready_rx) = mpsc::channel::<Result<(), String>>(concurrency);
    let (go_tx, _) = watch::channel(false);
    let mut set: JoinSet<Result<WorkerResult, String>> = JoinSet::new();
    let base = cfg.requests / concurrency as u64;
    let rem = cfg.requests % concurrency as u64;

    for w in 0..concurrency {
        let count = base + if (w as u64) < rem { 1 } else { 0 };
        let cfg = Arc::clone(&cfg);
        let token = token.clone();
        let ready_tx = ready_tx.clone();
        let go_tx = go_tx.clone();
        set.spawn(async move {
            let (mut sender, _conn) = match connect(cfg.port).await {
                Ok(v) => v,
                Err(e) => {
                    let _ = ready_tx.send(Err(e)).await;
                    return Err("connect failed".into());
                }
            };
            if ready_tx.send(Ok(())).await.is_err() {
                return Err("driver canceled before start".into());
            }
            let mut go_rx = go_tx.subscribe();
            while !*go_rx.borrow() {
                if go_rx.changed().await.is_err() {
                    return Err("start signal canceled".into());
                }
            }
            let mut worker = Worker::new(w, &cfg);
            worker
                .run(count, &mut sender, &cfg, &token)
                .await
                .map_err(|e| format!("w{w}: {e}"))?;
            Ok(WorkerResult {
                worker: w,
                requests: worker.requests,
                open: worker.open.into_iter().collect(),
                slot_row: worker.slot_row,
                priority_delta: worker.priority_delta,
                audit_create: worker.audit_create,
                audit_update: worker.audit_update,
                audit_delete: worker.audit_delete,
                latencies: worker.latencies,
            })
        });
    }
    drop(ready_tx);

    for _ in 0..concurrency {
        match ready_rx.recv().await {
            Some(Ok(())) => {}
            Some(Err(e)) => return Err(format!("worker connect: {e}")),
            None => return Err("worker readiness channel closed".into()),
        }
    }

    eprintln!("__APP_WARMUP_DONE__");
    let _ = io::stderr().flush();
    let cpu_start = self_cpu_ticks();
    let server_cpu_start = cfg.server_pid.and_then(pid_cpu_ticks);
    let started = Instant::now();
    go_tx.send(true).map_err(|e| format!("start workers: {e}"))?;

    let mut totals = Totals {
        requests: 0,
        open_rows: Vec::new(),
        slot_rows: Vec::new(),
        priority_delta: 0,
        audit_create: 0,
        audit_update: 0,
        audit_delete: 0,
        latencies: BTreeMap::new(),
    };
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(wr)) => merge_result(&mut totals, wr)?,
            Ok(Err(e)) => {
                set.abort_all();
                return Err(e);
            }
            Err(e) => {
                set.abort_all();
                return Err(format!("worker task: {e}"));
            }
        }
    }
    let wall_s = started.elapsed().as_secs_f64();
    let cpu_end = self_cpu_ticks();
    let server_cpu_end = cfg.server_pid.and_then(pid_cpu_ticks);

    if totals.requests != cfg.requests {
        return Err(format!(
            "completed {} requests, expected {}",
            totals.requests, cfg.requests
        ));
    }

    let mut overall: Vec<u64> = totals
        .latencies
        .values()
        .flat_map(|samples| samples.iter().copied())
        .collect();
    if overall.len() as u64 != totals.requests {
        return Err(format!(
            "collected {} latency samples, expected {}",
            overall.len(),
            totals.requests
        ));
    }
    overall.sort_unstable();
    let rps = totals.requests as f64 / wall_s;
    let p50 = percentile_ms(&overall, 50.0);
    let p95 = percentile_ms(&overall, 95.0);
    let p99 = percentile_ms(&overall, 99.0);

    let mut by_scenario = serde_json::Map::new();
    for (name, samples) in &mut totals.latencies {
        samples.sort_unstable();
        let count = samples.len() as u64;
        let item = serde_json::json!({
            "count": count,
            "rps": rounded(count as f64 / wall_s, 1),
            "p50_ms": rounded(percentile_ms(samples, 50.0), 3),
            "p95_ms": rounded(percentile_ms(samples, 95.0), 3),
            "p99_ms": rounded(percentile_ms(samples, 99.0), 3),
        });
        by_scenario.insert((*name).to_string(), item);
    }

    // Expected final DB state: slots that changed, open created items, sequence
    // and audit totals. The verifier checks this against the working database.
    let mut expected_rows: BTreeMap<i64, ExpectedRow> = BTreeMap::new();
    for row in totals.slot_rows.into_iter().chain(totals.open_rows.into_iter()) {
        if expected_rows.insert(row.id, row).is_some() {
            return Err("duplicate expected final row".into());
        }
    }
    let rows: Vec<ExpectedRow> = expected_rows.into_values().collect();
    let open_count = rows
        .iter()
        .filter(|r| r.id > ITEMS)
        .count() as i64;
    let mut baseline_priority_sum: i64 = 0;
    for id in 1..=ITEMS {
        baseline_priority_sum += id % 6;
    }
    let mut audit_actions = BTreeMap::new();
    audit_actions.insert("create".to_string(), totals.audit_create);
    audit_actions.insert("update".to_string(), totals.audit_update);
    audit_actions.insert("delete".to_string(), totals.audit_delete);
    let expected = ExpectedState {
        items_count: ITEMS + open_count,
        priority_sum: baseline_priority_sum + totals.priority_delta,
        audit_actions,
        rows,
    };
    if let Some(path) = &cfg.expected_path {
        let bytes = serde_json::to_vec_pretty(&expected)
            .map_err(|e| format!("serialize expected state: {e}"))?;
        fs::write(path, bytes).map_err(|e| format!("write expected state {path}: {e}"))?;
    }

    let cpu_ms = (cpu_end.saturating_sub(cpu_start)) as f64 * 1000.0 / clock_ticks_per_sec();
    let server_cpu_ms = match (server_cpu_start, server_cpu_end) {
        (Some(a), Some(b)) => {
            Some((b.saturating_sub(a)) as f64 * 1000.0 / clock_ticks_per_sec())
        }
        _ => None,
    };
    let out = serde_json::json!({
        "requests": totals.requests,
        "warmup_requests": cfg.warmup,
        "concurrency": cfg.concurrency,
        "wall_s": rounded(wall_s, 6),
        "rps": rounded(rps, 1),
        "latency_ms": {
            "p50": rounded(p50, 3),
            "p95": rounded(p95, 3),
            "p99": rounded(p99, 3),
        },
        "errors": 0,
        "parity": parity,
        "driver_cpu_ms": rounded(cpu_ms, 3),
        "server_cpu_ms": server_cpu_ms.map(|v| rounded(v, 3)),
        "expected_items": expected.items_count,
        "expected_audit": {
            "create": totals.audit_create,
            "update": totals.audit_update,
            "delete": totals.audit_delete,
        },
        "by_scenario": by_scenario,
    });
    let line = serde_json::to_string(&out).map_err(|e| format!("serialize result: {e}"))?;
    println!("{line}");
    Ok(())
}

fn main() {
    let threads = env::var("APP_DRIVER_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        });
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()
        .expect("build tokio runtime");
    if let Err(err) = rt.block_on(run()) {
        eprintln!("app-driver: {err}");
        std::process::exit(1);
    }
}
