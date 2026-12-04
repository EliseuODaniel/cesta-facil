use crate::assistant::{interpret_prompt_auto, resolve_smart_basket_sync};
use crate::collector::{
    build_http_client, check_city_ceps, crawl_city, fetch_on_demand_query,
    fetch_on_demand_query_for_stores, CrawlMode,
};
use crate::db::{
    delete_feed_source, delete_flyer_source, delete_user_preference, get_b2b_insights,
    get_catalog_stats, get_spending_summary, insert_price_report, list_feed_sources,
    list_flyer_sources, list_user_preferences, record_preference_feedback, suggest_products,
    upsert_feed_source, upsert_flyer_source,
};
use crate::feeds::{sha256_hex, sync_all_feeds};
use crate::flyers::{current_llm_status, sync_all_flyers};
use crate::nfce::{
    fetch_public_nfce_url, import_receipt_into_db, parse_nfce_xml, parse_receipt_text,
    FetchUrlOutcome, NfceImportResponse,
};
use crate::normalizer::normalize_text;
use crate::optimizer::{
    compare_basket_specs, parse_basket_line, CompareItemSpec, CompareMode,
};
use crate::stores::{coverage_for_city, match_physical_store, stores_for_city, StoreAdapter, CITIES};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveTime, Utc, Weekday};
use rusqlite::Connection;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

const INDEX_HTML: &str = include_str!("../../public/index.html");
const ADMIN_HTML: &str = include_str!("../../public/admin.html");
const MANIFEST_JSON: &str = include_str!("../../public/manifest.webmanifest");
const SW_JS: &str = include_str!("../../public/sw.js");
const ICON_SVG: &str = include_str!("../../public/icon.svg");

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<std::sync::Mutex<Connection>>,
    pub db_path: PathBuf,
    pub crawl_lock: Arc<AsyncMutex<()>>,
    pub on_demand_cache: Arc<std::sync::Mutex<HashMap<String, DateTime<Utc>>>>,
    pub on_demand_sem: Arc<Semaphore>,
    pub schedule_hour: Option<u32>,
}

pub fn check_and_mark_on_demand(
    cache: &mut HashMap<String, DateTime<Utc>>,
    city_id: &str,
    query: &str,
    now: DateTime<Utc>,
) -> bool {
    let norm = normalize_text(query);
    if norm.len() < 4 {
        return false;
    }
    let ttl = ChronoDuration::hours(6);
    if cache.len() > 2000 {
        cache.retain(|_, ts| now - *ts < ttl);
    }
    let key = format!("{city_id}|{norm}");
    if let Some(prev) = cache.get(&key) {
        if now - *prev < ttl {
            return false;
        }
    }
    cache.insert(key, now);
    true
}

#[derive(Debug, Deserialize)]
struct CityQuery {
    city: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SuggestQuery {
    city: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum CompareItemInput {
    Text(String),
    Detailed {
        query: String,
        #[serde(rename = "fallbackQuery")]
        fallback_query: Option<String>,
        #[serde(rename = "displayLabel")]
        display_label: Option<String>,
        quantity: Option<i64>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompareRequest {
    city_id: Option<String>,
    items: Option<Vec<CompareItemInput>>,
    mode: Option<String>,
    transport_cost_reais: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CrawlRequest {
    city_id: Option<String>,
    mode: Option<String>,
    max_pages: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NfceImportRequest {
    city_id: Option<String>,
    qr_url: Option<String>,
    xml_text: Option<String>,
    plain_text: Option<String>,
    store_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceReportRequest {
    city_id: Option<String>,
    store_id: String,
    raw_name: String,
    app_price_cents: i64,
    shelf_price_cents: i64,
    note: Option<String>,
}

fn json_err(status: StatusCode, msg: impl Into<String>) -> axum::response::Response {
    (status, Json(serde_json::json!({ "error": msg.into() }))).into_response()
}

async fn handle_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn handle_admin() -> Html<&'static str> {
    Html(ADMIN_HTML)
}

async fn handle_suggest(
    State(state): State<AppState>,
    Query(q): Query<SuggestQuery>,
) -> impl IntoResponse {
    let city_id = q.city.unwrap_or_else(|| "curitiba-pr".to_string());
    let query = q.q.unwrap_or_default();
    let limit = q.limit.unwrap_or(6).clamp(1, 8);
    if query.trim().len() < 2 {
        return (StatusCode::OK, Json(serde_json::json!({ "suggestions": [] }))).into_response();
    }

    let db = state.db.clone();
    let city_c = city_id.clone();
    let query_c = query.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        suggest_products(&conn, &city_c, &query_c, limit)
    })
    .await;

    let mut suggestions = match res {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    let mut live_fetched = false;
    if suggestions.is_empty() && query.trim().len() >= 4 {
        let should_fetch = {
            let mut cache = state.on_demand_cache.lock().expect("cache lock poisoned");
            check_and_mark_on_demand(&mut cache, &city_id, &query, Utc::now())
        };
        if should_fetch {
            if let Ok(_permit) = state.on_demand_sem.acquire().await {
                if let Ok(added) = fetch_on_demand_query(state.db.clone(), &city_id, &query).await {
                    if added > 0 {
                        live_fetched = true;
                        let db2 = state.db.clone();
                        let city2 = city_id.clone();
                        let query2 = query.clone();
                        if let Ok(Ok(refetched)) = tokio::task::spawn_blocking(move || {
                            let conn = db2.lock().expect("db lock poisoned");
                            suggest_products(&conn, &city2, &query2, limit)
                        })
                        .await
                        {
                            suggestions = refetched;
                        }
                    }
                }
            }
        }
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({ "suggestions": suggestions, "liveFetched": live_fetched })),
    )
        .into_response()
}

async fn handle_manifest() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/manifest+json; charset=utf-8")],
        MANIFEST_JSON,
    )
}

async fn handle_sw() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        SW_JS,
    )
}

async fn handle_icon() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")],
        ICON_SVG,
    )
}

async fn handle_cities() -> impl IntoResponse {
    let payload: Vec<_> = CITIES
        .iter()
        .map(|c| {
            let stores: Vec<_> = stores_for_city(Some(c.id))
                .into_iter()
                .map(|s| serde_json::json!({ "id": s.id, "name": s.name, "baseUrl": s.base_url }))
                .collect();
            let coverage = coverage_for_city(c.id);
            let nfce_count = coverage
                .iter()
                .filter(|x| x.mode == "nfce_crowdsourced")
                .count();
            serde_json::json!({
                "id": c.id,
                "name": c.name,
                "state": c.state,
                "defaultPostalCode": c.default_postal_code,
                "storeCount": stores.len(),
                "nfceCount": nfce_count,
                "totalMappedCount": coverage.len(),
                "stores": stores,
                "coverageDirectory": coverage,
            })
        })
        .collect();
    Json(serde_json::json!({ "cities": payload }))
}

fn next_scheduled_run_iso(hour: Option<u32>) -> Option<String> {
    let h = hour?;
    let now = Local::now();
    let target_time = NaiveTime::from_hms_opt(h.min(23), 0, 0)?;
    let mut next = now.date_naive().and_time(target_time);
    if now.naive_local() >= next {
        next += ChronoDuration::days(1);
    }
    Some(next.format("%Y-%m-%dT%H:%M:%S").to_string())
}

async fn handle_stats(
    State(state): State<AppState>,
    Query(q): Query<CityQuery>,
) -> impl IntoResponse {
    let db = state.db.clone();
    let db_path = state.db_path.clone();
    let city_opt = q.city.clone();
    let schedule_hour = state.schedule_hour;

    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        get_catalog_stats(&conn, Some(&db_path), city_opt.as_deref())
    })
    .await;

    match res {
        Ok(Ok(stats)) => {
            let mut val = serde_json::to_value(stats).unwrap();
            val["scheduler"] = serde_json::json!({
                "enabled": schedule_hour.is_some(),
                "hourLocal": schedule_hour,
                "dailyMode": "hybrid",
                "weeklyDeepDay": "Domingo",
                "onDemandEnabled": true,
                "nextRunLocal": next_scheduled_run_iso(schedule_hour),
            });
            val["llmStatus"] = serde_json::to_value(current_llm_status()).unwrap();
            (StatusCode::OK, Json(val)).into_response()
        }
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_b2b(
    State(state): State<AppState>,
    Query(q): Query<CityQuery>,
) -> impl IntoResponse {
    let city_id = q.city.unwrap_or_else(|| "curitiba-pr".to_string());
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        get_b2b_insights(&conn, &city_id)
    })
    .await;

    match res {
        Ok(Ok(insights)) => (StatusCode::OK, Json(serde_json::to_value(insights).unwrap())).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn to_compare_specs(items: &[CompareItemInput]) -> Vec<CompareItemSpec> {
    items
        .iter()
        .filter_map(|inp| match inp {
            CompareItemInput::Text(line) => {
                let parsed = parse_basket_line(line)?;
                Some(CompareItemSpec {
                    raw: parsed.raw,
                    query: parsed.query,
                    fallback_query: None,
                    display_label: None,
                    quantity: parsed.quantity,
                })
            }
            CompareItemInput::Detailed {
                query,
                fallback_query,
                display_label,
                quantity,
            } => {
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let parsed = parse_basket_line(trimmed);
                let qty = quantity
                    .filter(|q| *q > 0)
                    .or_else(|| parsed.as_ref().map(|p| p.quantity))
                    .unwrap_or(1);
                let clean_q = parsed
                    .as_ref()
                    .map(|p| p.query.clone())
                    .unwrap_or_else(|| trimmed.to_string());
                Some(CompareItemSpec {
                    raw: trimmed.to_string(),
                    query: clean_q,
                    fallback_query: fallback_query
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    display_label: display_label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    quantity: qty,
                })
            }
        })
        .collect()
}

async fn handle_compare(
    State(state): State<AppState>,
    Json(payload): Json<CompareRequest>,
) -> impl IntoResponse {
    let items_in = payload.items.unwrap_or_default();
    let specs = to_compare_specs(&items_in);
    if specs.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Envie ao menos 1 item na lista.");
    }

    let city_id = payload.city_id.unwrap_or_else(|| "curitiba-pr".to_string());
    let mode = if payload.mode.as_deref() == Some("mesmo_ean") {
        CompareMode::MesmoEan
    } else {
        CompareMode::Equivalente
    };

    let transport_reais = payload
        .transport_cost_reais
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(12.0);
    let transport_cost_cents = (transport_reais * 100.0).round() as i64;

    let db = state.db.clone();
    let city_c = city_id.clone();
    let specs_c = specs.clone();
    let res = tokio::task::spawn_blocking(move || {
        let mut conn = db.lock().expect("db lock poisoned");
        compare_basket_specs(&mut conn, &city_c, &specs_c, mode, transport_cost_cents, true)
    })
    .await;

    let mut cmp = match res {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    // Camada 3: Busca sob demanda nas redes online que faltaram este item (ate 3 itens)
    let online_store_ids: Vec<String> = stores_for_city(Some(&city_id))
        .into_iter()
        .filter(|s| {
            matches!(
                s.adapter,
                StoreAdapter::Vtex | StoreAdapter::TendaRest | StoreAdapter::GpaSearch
            )
        })
        .map(|s| s.id.to_string())
        .collect();

    let mut missing_tasks: Vec<(String, Vec<String>)> = cmp
        .items
        .iter()
        .enumerate()
        .filter_map(|(idx, it)| {
            let missing_online: Vec<String> = online_store_ids
                .iter()
                .filter(|sid| it.offers_by_store.get(*sid).and_then(|o| o.as_ref()).is_none())
                .cloned()
                .collect();
            if missing_online.is_empty() {
                return None;
            }
            let clean_q = specs
                .get(idx)
                .and_then(|sp| sp.fallback_query.as_deref())
                .unwrap_or(&it.query)
                .to_string();
            Some((clean_q, missing_online))
        })
        .collect();

    missing_tasks.sort_by(|a, b| b.1.len().cmp(&a.1.len()));

    let mut enriched_queries = Vec::new();
    let mut total_added = 0_i64;
    for (rq, target_stores) in missing_tasks.into_iter().take(3) {
        let should_fetch = {
            let mut cache = state.on_demand_cache.lock().expect("cache lock poisoned");
            check_and_mark_on_demand(&mut cache, &city_id, &rq, Utc::now())
        };
        if !should_fetch {
            continue;
        }
        if let Ok(_permit) = state.on_demand_sem.acquire().await {
            if let Ok(added) =
                fetch_on_demand_query_for_stores(state.db.clone(), &city_id, &rq, Some(&target_stores))
                    .await
            {
                if added > 0 {
                    total_added += added;
                    enriched_queries.push(rq);
                }
            }
        }
    }

    if total_added > 0 {
        let db2 = state.db.clone();
        let city2 = city_id.clone();
        let specs2 = specs.clone();
        if let Ok(Ok(refreshed)) = tokio::task::spawn_blocking(move || {
            let mut conn = db2.lock().expect("db lock poisoned");
            compare_basket_specs(&mut conn, &city2, &specs2, mode, transport_cost_cents, false)
        })
        .await
        {
            cmp = refreshed;
        }
    }

    let mut val = serde_json::to_value(cmp).unwrap();
    if total_added > 0 {
        val["onDemandEnriched"] = serde_json::json!({
            "queries": enriched_queries,
            "productsAdded": total_added,
        });
    }
    (StatusCode::OK, Json(val)).into_response()
}

async fn handle_crawl(
    State(state): State<AppState>,
    Json(payload): Json<CrawlRequest>,
) -> impl IntoResponse {
    let Ok(_guard) = state.crawl_lock.try_lock() else {
        return json_err(StatusCode::CONFLICT, "Coleta ja esta em andamento. Aguarde concluir.");
    };

    let city_opt = payload.city_id.clone();
    let mode = payload
        .mode
        .as_deref()
        .map(CrawlMode::from_str)
        .unwrap_or(CrawlMode::Hybrid);
    let max_pages = payload.max_pages.unwrap_or(3).clamp(1, 10);

    match crawl_city(state.db.clone(), city_opt.as_deref(), mode, max_pages, None).await {
        Ok(report) => {
            let db = state.db.clone();
            let db_path = state.db_path.clone();
            let stats_city = city_opt.clone();
            let stats_res = tokio::task::spawn_blocking(move || {
                let conn = db.lock().expect("db lock poisoned");
                get_catalog_stats(&conn, Some(&db_path), stats_city.as_deref())
            })
            .await;

            match stats_res {
                Ok(Ok(stats)) => (
                    StatusCode::OK,
                    Json(serde_json::json!({ "report": report, "stats": stats })),
                )
                    .into_response(),
                Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
                Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            }
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn handle_cep_check(Query(q): Query<CityQuery>) -> impl IntoResponse {
    let city_id = q.city.unwrap_or_else(|| "curitiba-pr".to_string());
    match check_city_ceps(&city_id).await {
        Ok(rep) => (StatusCode::OK, Json(serde_json::to_value(rep).unwrap())).into_response(),
        Err(e) => json_err(StatusCode::BAD_REQUEST, e),
    }
}

async fn handle_nfce_import(
    State(state): State<AppState>,
    Json(payload): Json<NfceImportRequest>,
) -> impl IntoResponse {
    let city_id = payload.city_id.unwrap_or_else(|| "curitiba-pr".to_string());

    if let Some(xml) = payload.xml_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = match parse_nfce_xml(xml) {
            Ok(p) => p,
            Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
        };
        let db = state.db.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut conn = db.lock().expect("db lock poisoned");
            import_receipt_into_db(&mut conn, &city_id, parsed, "xml_upload")
        })
        .await;
        return match res {
            Ok(Ok(r)) => (StatusCode::OK, Json(serde_json::to_value(r).unwrap())).into_response(),
            Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }

    if let Some(txt) = payload.plain_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = match parse_receipt_text(txt, payload.store_name.as_deref()) {
            Ok(p) => p,
            Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
        };
        let db = state.db.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut conn = db.lock().expect("db lock poisoned");
            import_receipt_into_db(&mut conn, &city_id, parsed, "text_paste")
        })
        .await;
        return match res {
            Ok(Ok(r)) => (StatusCode::OK, Json(serde_json::to_value(r).unwrap())).into_response(),
            Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }

    if let Some(url) = payload.qr_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Ok(client) = build_http_client() else {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "Falha ao criar cliente HTTP");
        };
        match fetch_public_nfce_url(&client, url).await {
            FetchUrlOutcome::Parsed(parsed) => {
                let db = state.db.clone();
                let res = tokio::task::spawn_blocking(move || {
                    let mut conn = db.lock().expect("db lock poisoned");
                    import_receipt_into_db(&mut conn, &city_id, parsed, "qr_url")
                })
                .await;
                return match res {
                    Ok(Ok(r)) => (StatusCode::OK, Json(serde_json::to_value(r).unwrap())).into_response(),
                    Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
                    Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
                };
            }
            FetchUrlOutcome::CaptchaOrBlocked { key_meta, reason } => {
                let out = NfceImportResponse {
                    status: "captcha_required",
                    message: reason,
                    receipt_id: None,
                    key_meta,
                    store_name: None,
                    published_store_id: None,
                    published_store_name: None,
                    published_items_count: 0,
                    total_cents: None,
                    item_count: 0,
                    potential_savings_cents: 0,
                    items: Vec::new(),
                };
                return (StatusCode::OK, Json(serde_json::to_value(out).unwrap())).into_response();
            }
            FetchUrlOutcome::Unparsed { key_meta, reason } => {
                let out = NfceImportResponse {
                    status: "manual_paste_required",
                    message: reason,
                    receipt_id: None,
                    key_meta,
                    store_name: None,
                    published_store_id: None,
                    published_store_name: None,
                    published_items_count: 0,
                    total_cents: None,
                    item_count: 0,
                    potential_savings_cents: 0,
                    items: Vec::new(),
                };
                return (StatusCode::OK, Json(serde_json::to_value(out).unwrap())).into_response();
            }
        }
    }

    json_err(
        StatusCode::BAD_REQUEST,
        "Informe qrUrl, xmlText ou plainText para importar o cupom.",
    )
}

async fn handle_nfce_receipts(
    State(state): State<AppState>,
    Query(q): Query<CityQuery>,
) -> impl IntoResponse {
    let city_id = q.city.unwrap_or_else(|| "curitiba-pr".to_string());
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        get_spending_summary(&conn, &city_id)
    })
    .await;

    match res {
        Ok(Ok(summary)) => (StatusCode::OK, Json(serde_json::to_value(summary).unwrap())).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_price_report(
    State(state): State<AppState>,
    Json(payload): Json<PriceReportRequest>,
) -> impl IntoResponse {
    let city_id = payload.city_id.unwrap_or_else(|| "curitiba-pr".to_string());
    if payload.raw_name.trim().is_empty() || payload.shelf_price_cents <= 0 {
        return json_err(
            StatusCode::BAD_REQUEST,
            "Informe o produto e um preco de gondola valido.",
        );
    }
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        insert_price_report(
            &conn,
            &city_id,
            &payload.store_id,
            payload.raw_name.trim(),
            payload.app_price_cents,
            payload.shelf_price_cents,
            payload.note.as_deref(),
            &now_iso,
        )
    })
    .await;

    match res {
        Ok(Ok(id)) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "id": id }))).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedCreateRequest {
    city_id: Option<String>,
    store_name: String,
    feed_url: String,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlyerCreateRequest {
    city_id: Option<String>,
    store_name: String,
    source_url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncCityRequest {
    city_id: Option<String>,
    max_pages: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssistantPlanRequest {
    city_id: Option<String>,
    profile_id: Option<String>,
    prompt: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedbackEventPayload {
    intent_key: String,
    from_name: Option<String>,
    to_name: String,
    to_brand: Option<String>,
    to_pack: Option<String>,
    to_ean: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssistantFeedbackRequest {
    city_id: Option<String>,
    profile_id: Option<String>,
    action: Option<String>,
    events: Vec<FeedbackEventPayload>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileQuery {
    profile_id: Option<String>,
}

async fn handle_assistant_plan(
    State(state): State<AppState>,
    Json(payload): Json<AssistantPlanRequest>,
) -> impl IntoResponse {
    if payload.prompt.trim().is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Diga o que você precisa comprar.");
    }
    let city_id = payload.city_id.unwrap_or_else(|| "curitiba-pr".to_string());
    let profile_id = payload
        .profile_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());

    let prefs = {
        let db = state.db.clone();
        let pid = profile_id.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db.lock().expect("db lock poisoned");
            list_user_preferences(&conn, &pid)
        })
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default()
    };

    let client = match build_http_client() {
        Ok(c) => c,
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    let (summary, model, engine, intents, clarifications) =
        interpret_prompt_auto(&client, &payload.prompt, &prefs).await;

    let db1 = state.db.clone();
    let city1 = city_id.clone();
    let prof1 = profile_id.clone();
    let sum1 = summary.clone();
    let eng1 = engine.clone();
    let mod1 = model.clone();
    let intents1 = intents.clone();
    let clar1 = clarifications.clone();

    let first_res = tokio::task::spawn_blocking(move || {
        let conn = db1.lock().expect("db lock poisoned");
        resolve_smart_basket_sync(&conn, &city1, &prof1, sum1, eng1, mod1, intents1, clar1)
    })
    .await;

    let mut plan = match first_res {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    // Camada 3 (sob demanda): para ate 2 itens nao encontrados na cidade
    let missing_queries: Vec<String> = plan
        .items
        .iter()
        .filter(|it| it.chosen.is_none())
        .take(2)
        .map(|it| it.query_used.clone())
        .collect();

    let mut fetched_any = false;
    for mq in missing_queries {
        let should_fetch = {
            let mut cache = state.on_demand_cache.lock().expect("cache lock poisoned");
            check_and_mark_on_demand(&mut cache, &city_id, &mq, Utc::now())
        };
        if should_fetch {
            if let Ok(_permit) = state.on_demand_sem.acquire().await {
                if let Ok(added) = fetch_on_demand_query(state.db.clone(), &city_id, &mq).await {
                    if added > 0 {
                        fetched_any = true;
                    }
                }
            }
        }
    }

    if fetched_any {
        let db2 = state.db.clone();
        let city2 = city_id.clone();
        let prof2 = profile_id.clone();
        if let Ok(Ok(refreshed)) = tokio::task::spawn_blocking(move || {
            let conn = db2.lock().expect("db lock poisoned");
            resolve_smart_basket_sync(
                &conn,
                &city2,
                &prof2,
                summary,
                engine,
                model,
                intents,
                clarifications,
            )
        })
        .await
        {
            plan = refreshed;
        }
    }

    (StatusCode::OK, Json(serde_json::to_value(plan).unwrap())).into_response()
}

async fn handle_assistant_feedback(
    State(state): State<AppState>,
    Json(payload): Json<AssistantFeedbackRequest>,
) -> impl IntoResponse {
    let city_id = payload.city_id.unwrap_or_else(|| "curitiba-pr".to_string());
    let profile_id = payload
        .profile_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());
    let action = payload.action.unwrap_or_else(|| "swap".to_string());
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        for ev in &payload.events {
            record_preference_feedback(
                &conn,
                &profile_id,
                &city_id,
                &ev.intent_key,
                &action,
                ev.from_name.as_deref(),
                &ev.to_name,
                ev.to_brand.as_deref(),
                ev.to_pack.as_deref(),
                ev.to_ean.as_deref(),
                &now_iso,
            )?;
        }
        let prefs = list_user_preferences(&conn, &profile_id)?;
        Ok::<usize, rusqlite::Error>(prefs.len())
    })
    .await;

    match res {
        Ok(Ok(count)) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "learnedCount": count })),
        )
            .into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_list_preferences(
    State(state): State<AppState>,
    Query(q): Query<ProfileQuery>,
) -> impl IntoResponse {
    let profile_id = q
        .profile_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        list_user_preferences(&conn, &profile_id)
    })
    .await;
    match res {
        Ok(Ok(prefs)) => (
            StatusCode::OK,
            Json(serde_json::json!({ "preferences": prefs })),
        )
            .into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_delete_preference(
    State(state): State<AppState>,
    AxumPath(intent_key): AxumPath<String>,
    Query(q): Query<ProfileQuery>,
) -> impl IntoResponse {
    let profile_id = q
        .profile_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        delete_user_preference(&conn, &profile_id, &intent_key)
    })
    .await;
    match res {
        Ok(Ok(deleted)) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": deleted > 0 })),
        )
            .into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_list_feeds(
    State(state): State<AppState>,
    Query(q): Query<CityQuery>,
) -> impl IntoResponse {
    let db = state.db.clone();
    let city_opt = q.city.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        list_feed_sources(&conn, city_opt.as_deref())
    })
    .await;
    match res {
        Ok(Ok(feeds)) => (StatusCode::OK, Json(serde_json::json!({ "feeds": feeds }))).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_add_feed(
    State(state): State<AppState>,
    Json(payload): Json<FeedCreateRequest>,
) -> impl IntoResponse {
    let city_id = payload.city_id.unwrap_or_else(|| "curitiba-pr".to_string());
    if payload.store_name.trim().is_empty() || payload.feed_url.trim().is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Informe storeName e feedUrl.");
    }
    let (store_id, canonical_name) = match_physical_store(&city_id, &payload.store_name);
    let format = payload.format.unwrap_or_else(|| "auto".to_string());
    let feed_id = format!(
        "feed-{}",
        &sha256_hex(format!("{city_id}|{}|{}", store_id, payload.feed_url.trim()).as_bytes())[..10]
    );
    let url = payload.feed_url.trim().to_string();
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        upsert_feed_source(&conn, &feed_id, &city_id, &store_id, &canonical_name, &url, &format)?;
        Ok::<String, rusqlite::Error>(feed_id)
    })
    .await;
    match res {
        Ok(Ok(id)) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "id": id }))).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_delete_feed(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        delete_feed_source(&conn, &id)
    })
    .await;
    match res {
        Ok(Ok(deleted)) => (StatusCode::OK, Json(serde_json::json!({ "ok": deleted > 0 }))).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_sync_feeds(
    State(state): State<AppState>,
    Json(payload): Json<SyncCityRequest>,
) -> impl IntoResponse {
    match sync_all_feeds(state.db.clone(), payload.city_id.as_deref()).await {
        Ok(rep) => (StatusCode::OK, Json(serde_json::to_value(rep).unwrap())).into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn handle_list_flyers(
    State(state): State<AppState>,
    Query(q): Query<CityQuery>,
) -> impl IntoResponse {
    let db = state.db.clone();
    let city_opt = q.city.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        list_flyer_sources(&conn, city_opt.as_deref())
    })
    .await;
    match res {
        Ok(Ok(flyers)) => (
            StatusCode::OK,
            Json(serde_json::json!({ "flyers": flyers, "llmStatus": current_llm_status() })),
        )
            .into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_add_flyer(
    State(state): State<AppState>,
    Json(payload): Json<FlyerCreateRequest>,
) -> impl IntoResponse {
    let city_id = payload.city_id.unwrap_or_else(|| "curitiba-pr".to_string());
    if payload.store_name.trim().is_empty() || payload.source_url.trim().is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Informe storeName e sourceUrl.");
    }
    let (store_id, canonical_name) = match_physical_store(&city_id, &payload.store_name);
    let flyer_id = format!(
        "flyer-{}",
        &sha256_hex(format!("{city_id}|{}|{}", store_id, payload.source_url.trim()).as_bytes())[..10]
    );
    let url = payload.source_url.trim().to_string();
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        upsert_flyer_source(&conn, &flyer_id, &city_id, &store_id, &canonical_name, &url)?;
        Ok::<String, rusqlite::Error>(flyer_id)
    })
    .await;
    match res {
        Ok(Ok(id)) => (StatusCode::OK, Json(serde_json::json!({ "ok": true, "id": id }))).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_delete_flyer(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        delete_flyer_source(&conn, &id)
    })
    .await;
    match res {
        Ok(Ok(deleted)) => (StatusCode::OK, Json(serde_json::json!({ "ok": deleted > 0 }))).into_response(),
        Ok(Err(e)) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn handle_sync_flyers(
    State(state): State<AppState>,
    Json(payload): Json<SyncCityRequest>,
) -> impl IntoResponse {
    match sync_all_flyers(state.db.clone(), payload.city_id.as_deref()).await {
        Ok(rep) => (StatusCode::OK, Json(serde_json::to_value(rep).unwrap())).into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn handle_sync_all(
    State(state): State<AppState>,
    Json(payload): Json<SyncCityRequest>,
) -> impl IntoResponse {
    let Ok(_guard) = state.crawl_lock.try_lock() else {
        return json_err(StatusCode::CONFLICT, "Coleta ja esta em andamento. Aguarde concluir.");
    };
    let city_opt = payload.city_id.clone();
    let max_pages = payload.max_pages.unwrap_or(3).clamp(1, 10);

    let crawl_rep = match crawl_city(
        state.db.clone(),
        city_opt.as_deref(),
        CrawlMode::Hybrid,
        max_pages,
        None,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let feeds_rep = sync_all_feeds(state.db.clone(), city_opt.as_deref()).await.ok();
    let flyers_rep = sync_all_flyers(state.db.clone(), city_opt.as_deref()).await.ok();

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "crawl": crawl_rep,
            "feeds": feeds_rep,
            "flyers": flyers_rep,
        })),
    )
        .into_response()
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(handle_index))
        .route("/admin", get(handle_admin))
        .route("/manifest.webmanifest", get(handle_manifest))
        .route("/sw.js", get(handle_sw))
        .route("/icon.svg", get(handle_icon))
        .route("/api/cities", get(handle_cities))
        .route("/api/stats", get(handle_stats))
        .route("/api/suggest", get(handle_suggest))
        .route("/api/assistant/plan", post(handle_assistant_plan))
        .route("/api/assistant/feedback", post(handle_assistant_feedback))
        .route("/api/assistant/preferences", get(handle_list_preferences))
        .route("/api/assistant/preferences/{intentKey}", delete(handle_delete_preference))
        .route("/api/b2b/insights", get(handle_b2b))
        .route("/api/compare", post(handle_compare))
        .route("/api/crawl", post(handle_crawl))
        .route("/api/sync-all", post(handle_sync_all))
        .route("/api/feeds", get(handle_list_feeds).post(handle_add_feed))
        .route("/api/feeds/{id}", delete(handle_delete_feed))
        .route("/api/feeds/sync", post(handle_sync_feeds))
        .route("/api/flyers", get(handle_list_flyers).post(handle_add_flyer))
        .route("/api/flyers/{id}", delete(handle_delete_flyer))
        .route("/api/flyers/sync", post(handle_sync_flyers))
        .route("/api/cep-check", get(handle_cep_check))
        .route("/api/nfce/import", post(handle_nfce_import))
        .route("/api/nfce/receipts", get(handle_nfce_receipts))
        .route("/api/price-reports", post(handle_price_report))
        .with_state(state)
}

fn spawn_daily_scheduler(state: AppState, hour: u32) {
    tokio::spawn(async move {
        loop {
            let now = Local::now();
            let target_time = NaiveTime::from_hms_opt(hour.min(23), 0, 0).unwrap();
            let mut next = now.date_naive().and_time(target_time);
            if now.naive_local() >= next {
                next += ChronoDuration::days(1);
            }
            let wait_secs = (next - now.naive_local()).num_seconds().max(5) as u64;
            println!(
                "[Scheduler] Proxima sincronizacao completa (APIs + Feeds + Encartes IA) agendada para {} ({}s)",
                next.format("%Y-%m-%d %H:%M:%S"),
                wait_secs
            );
            tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;

            if let Ok(_guard) = state.crawl_lock.try_lock() {
                let is_sunday = Local::now().weekday() == Weekday::Sun;
                let (sched_mode, sched_pages) = if is_sunday {
                    (CrawlMode::Deep, 6)
                } else {
                    (CrawlMode::Hybrid, 3)
                };
                println!(
                    "[Scheduler] Executando sync-all automatico [mode={}, max_pages={}]...",
                    sched_mode.as_str(),
                    sched_pages
                );
                match crawl_city(state.db.clone(), None, sched_mode, sched_pages, None).await {
                    Ok(rep) => println!(
                        "[Scheduler] Crawl: {} SKUs | {}/{} redes OK | {} ms | {:.2} MB RSS",
                        rep.products_upserted, rep.stores_ok, rep.stores.len(), rep.duration_ms, rep.peak_rss_mb
                    ),
                    Err(e) => eprintln!("[Scheduler] Erro crawl: {e}"),
                }
                if let Ok(frep) = sync_all_feeds(state.db.clone(), None).await {
                    println!("[Scheduler] Feeds: {}/{} fontes | {} itens", frep.synced_ok, frep.total_sources, frep.items_upserted);
                }
                if let Ok(yrep) = sync_all_flyers(state.db.clone(), None).await {
                    println!("[Scheduler] Encartes IA: {} fontes | {} itens", yrep.total_sources, yrep.items_extracted);
                }
            }
        }
    });
}

pub async fn start_server(
    db: Arc<std::sync::Mutex<Connection>>,
    db_path: PathBuf,
    port: u16,
    schedule_hour: Option<u32>,
) -> Result<(), String> {
    let state = AppState {
        db,
        db_path,
        crawl_lock: Arc::new(AsyncMutex::new(())),
        on_demand_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
        on_demand_sem: Arc::new(Semaphore::new(2)),
        schedule_hour,
    };

    if let Some(h) = schedule_hour {
        spawn_daily_scheduler(state.clone(), h);
    }

    let app = build_router(state);
    let addr = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("Falha ao abrir {addr}: {e}"))?;
    println!("Cesta Facil (Rust PWA) rodando em http://{addr}");
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("Erro no servidor HTTP: {e}"))
}
