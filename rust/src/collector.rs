use crate::db::{
    record_crawl_run, seed_stores_and_coupons, update_store_crawl_meta, upsert_products_batch,
    CrawlRunInput, ProductUpsertInput,
};
use crate::feeds::sha256_hex;
use crate::memory::current_peak_rss_mb;
use crate::normalizer::{
    compute_price_per_base_unit, extract_pack_info, normalize_text, validate_ean,
};
use crate::stores::{
    find_city, is_grocery_category, stores_for_city, RegionStrategy, StoreAdapter, StoreConfig,
    ALL_STORES, CESTA_BASICA_QUERIES,
};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine;
use chrono::Utc;
use regex::Regex;
use reqwest::header::{ACCEPT, COOKIE, USER_AGENT};
use reqwest::Client;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CrawlMode {
    Queries,
    Categories,
    Hybrid,
    Deep,
}

impl CrawlMode {
    pub fn as_str(self) -> &'static str {
        match self {
            CrawlMode::Queries => "queries",
            CrawlMode::Categories => "categories",
            CrawlMode::Hybrid => "hybrid",
            CrawlMode::Deep => "deep",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "queries" => CrawlMode::Queries,
            "categories" => CrawlMode::Categories,
            "deep" => CrawlMode::Deep,
            _ => CrawlMode::Hybrid,
        }
    }
}

#[derive(Debug, Deserialize)]
struct VtexRegionSeller {
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct VtexRegionEntry {
    id: Option<String>,
    sellers: Option<Vec<VtexRegionSeller>>,
}

#[derive(Debug, Deserialize)]
struct VtexCategoryNode {
    id: Option<i64>,
    name: Option<String>,
    url: Option<String>,
    children: Option<Vec<VtexCategoryNode>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VtexCommertialOffer {
    #[serde(rename = "Price")]
    price: Option<f64>,
    #[serde(rename = "ListPrice")]
    list_price: Option<f64>,
    #[serde(rename = "AvailableQuantity")]
    available_quantity: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct VtexSeller {
    #[serde(rename = "commertialOffer")]
    commertial_offer: Option<VtexCommertialOffer>,
}

#[derive(Debug, Deserialize)]
struct VtexImage {
    #[serde(rename = "imageUrl")]
    image_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VtexItem {
    item_id: Option<String>,
    ean: Option<String>,
    name: Option<String>,
    name_complete: Option<String>,
    images: Option<Vec<VtexImage>>,
    sellers: Option<Vec<VtexSeller>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VtexProduct {
    product_id: Option<String>,
    product_name: Option<String>,
    brand: Option<String>,
    categories: Option<Vec<String>>,
    link: Option<String>,
    link_text: Option<String>,
    items: Option<Vec<VtexItem>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VtexSearchResponse {
    products: Option<Vec<VtexProduct>>,
    records_filtered: Option<usize>,
}

// --- Tenda Atacado REST DTOs ---

#[derive(Debug, Deserialize)]
struct TendaDepartment {
    id: Option<i64>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TendaDeptRef {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TendaProduct {
    pub id: Option<serde_json::Value>,
    pub sku: Option<String>,
    pub barcode: Option<String>,
    pub name: Option<String>,
    pub brand: Option<String>,
    pub price: Option<f64>,
    pub availability: Option<String>,
    pub total_stock: Option<i64>,
    pub url: Option<String>,
    pub thumbnail: Option<String>,
    pub department: Option<TendaDeptRef>,
}

#[derive(Debug, Deserialize)]
pub struct TendaSearchResponse {
    pub total_pages: Option<usize>,
    pub products: Option<Vec<TendaProduct>>,
}

// --- GPA / Pao de Acucar Search DTOs ---

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpaProduct {
    pub id: Option<serde_json::Value>,
    pub sku: Option<String>,
    pub name: Option<String>,
    pub brand: Option<String>,
    pub price: Option<f64>,
    pub stock: Option<bool>,
    pub url_details: Option<String>,
    pub product_images: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpaSearchResponse {
    pub total_products: Option<usize>,
    pub products: Option<Vec<GpaProduct>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCrawlReport {
    pub store_id: String,
    pub city_id: String,
    pub store_name: String,
    pub region_id: Option<String>,
    pub categories_scanned: usize,
    pub requests: i64,
    pub bytes: i64,
    pub products_upserted: i64,
    pub history_logged: i64,
    pub duration_ms: i64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrawlReport {
    pub city_id: String,
    pub mode: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: i64,
    pub requests_count: i64,
    pub bytes_downloaded: i64,
    pub products_upserted: i64,
    pub history_logged: i64,
    pub peak_rss_mb: f64,
    pub stores_ok: i64,
    pub stores: Vec<StoreCrawlReport>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NeighborhoodProbe {
    pub neighborhood: String,
    pub postal_code: String,
    pub region_id: Option<String>,
    pub sellers: Vec<String>,
    pub sample_product: Option<String>,
    pub sample_price_cents: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCepCheckReport {
    pub store_id: String,
    pub store_name: String,
    pub region_varies_by_cep: bool,
    pub price_varies_by_cep: bool,
    pub probes: Vec<NeighborhoodProbe>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CityCepCheckReport {
    pub city_id: String,
    pub city_name: String,
    pub stores: Vec<StoreCepCheckReport>,
}

const DEFAULT_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn build_http_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .timeout(Duration::from_secs(15))
        .pool_max_idle_per_host(8)
        .gzip(true)
        .brotli(true)
        .build()
}

pub fn build_fast_http_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .timeout(Duration::from_secs(5))
        .pool_max_idle_per_host(6)
        .gzip(true)
        .brotli(true)
        .build()
}

fn build_vtex_segment_cookie(region_id: &str) -> String {
    let payload = serde_json::json!({
        "campaigns": null,
        "channel": "1",
        "priceTables": null,
        "regionId": region_id,
        "utm_campaign": null,
        "utm_source": null,
        "utmi_campaign": null,
        "currencyCode": "BRL",
        "currencySymbol": "R$",
        "countryCode": "BRA",
        "cultureInfo": "pt-BR",
        "admin_cultureInfo": "pt-BR",
        "channelPrivacy": "public"
    });
    BASE64_STD.encode(payload.to_string().as_bytes())
}

fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

async fn fetch_json_with_retry<T: for<'de> Deserialize<'de>>(
    client: &Client,
    url: &str,
    cookie_header: Option<&str>,
    max_retries: usize,
) -> Result<(T, i64, i64), String> {
    let mut requests = 0_i64;
    let mut last_err = String::new();

    for attempt in 0..=max_retries {
        requests += 1;
        let mut req = client
            .get(url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, DEFAULT_UA);
        if let Some(c) = cookie_header {
            req = req.header(COOKIE, c);
        }

        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.as_u16() == 403 {
                    return Err(format!("HTTP 403 (acesso bloqueado pela origem em {url})"));
                }
                if status.as_u16() == 429 || status.is_server_error() {
                    let body = resp.text().await.unwrap_or_default();
                    let snippet: String = body.chars().take(80).collect();
                    last_err = format!("HTTP {} ({snippet})", status.as_u16());
                } else if !status.is_success() {
                    return Err(format!("HTTP {} em {url}", status.as_u16()));
                } else {
                    match resp.text().await {
                        Ok(raw) => {
                            let bytes = raw.len() as i64;
                            match serde_json::from_str::<T>(&raw) {
                                Ok(parsed) => return Ok((parsed, bytes, requests)),
                                Err(e) => last_err = format!("JSON invalido: {e}"),
                            }
                        }
                        Err(e) => last_err = e.to_string(),
                    }
                }
            }
            Err(e) => last_err = e.to_string(),
        }

        if attempt < max_retries {
            tokio::time::sleep(Duration::from_millis(350 * (attempt as u64 + 1))).await;
        }
    }

    Err(last_err)
}

async fn post_json_with_retry<B: Serialize, T: for<'de> Deserialize<'de>>(
    client: &Client,
    url: &str,
    body: &B,
    origin: Option<&str>,
    max_retries: usize,
) -> Result<(T, i64, i64), String> {
    let mut requests = 0_i64;
    let mut last_err = String::new();

    for attempt in 0..=max_retries {
        requests += 1;
        let mut req = client
            .post(url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, DEFAULT_UA)
            .json(body);
        if let Some(orig) = origin {
            req = req.header("Origin", orig);
        }

        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.as_u16() == 403 {
                    return Err(format!("HTTP 403 em {url}"));
                }
                if status.as_u16() == 429 || status.is_server_error() {
                    last_err = format!("HTTP {}", status.as_u16());
                } else if !status.is_success() {
                    return Err(format!("HTTP {} em {url}", status.as_u16()));
                } else {
                    match resp.text().await {
                        Ok(raw) => {
                            let bytes = raw.len() as i64;
                            match serde_json::from_str::<T>(&raw) {
                                Ok(parsed) => return Ok((parsed, bytes, requests)),
                                Err(e) => last_err = format!("JSON invalido: {e}"),
                            }
                        }
                        Err(e) => last_err = e.to_string(),
                    }
                }
            }
            Err(e) => last_err = e.to_string(),
        }

        if attempt < max_retries {
            tokio::time::sleep(Duration::from_millis(350 * (attempt as u64 + 1))).await;
        }
    }

    Err(last_err)
}

async fn resolve_vtex_region_detail(
    client: &Client,
    base_url: &str,
    postal_code: &str,
) -> (Option<String>, Vec<String>, i64, i64) {
    let url = format!(
        "{base_url}/api/checkout/pub/regions?country=BRA&postalCode={}",
        url_encode_component(postal_code)
    );
    match fetch_json_with_retry::<Vec<VtexRegionEntry>>(client, &url, None, 1).await {
        Ok((entries, bytes, reqs)) => {
            if let Some(first) = entries.into_iter().next() {
                let sellers = first
                    .sellers
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|s| s.id)
                    .collect();
                (first.id, sellers, bytes, reqs)
            } else {
                (None, Vec::new(), bytes, reqs)
            }
        }
        Err(_) => (None, Vec::new(), 0, 1),
    }
}

fn pick_best_offer(item: &VtexItem) -> Option<(f64, Option<f64>)> {
    let sellers = item.sellers.as_deref()?;
    let mut best: Option<(f64, Option<f64>)> = None;

    for s in sellers {
        let Some(o) = s.commertial_offer.as_ref() else {
            continue;
        };
        let Some(price) = o.price else { continue };
        let qty = o.available_quantity.unwrap_or(0);
        if price > 0.0 && qty > 0 {
            let list_p = o.list_price.filter(|&lp| lp > 0.0);
            if best.map(|(bp, _)| price < bp).unwrap_or(true) {
                best = Some((price, list_p));
            }
        }
    }
    best
}

fn normalize_vtex_product(
    store: &StoreConfig,
    prod: VtexProduct,
    now_iso: &str,
) -> Option<ProductUpsertInput> {
    let items = prod.items?;
    let mut chosen: Option<(VtexItem, f64, Option<f64>)> = None;
    for item in items {
        if let Some((price, list_p)) = pick_best_offer(&item) {
            chosen = Some((item, price, list_p));
            break;
        }
    }
    let (chosen_item, price_reais, list_price_reais) = chosen?;

    let raw_name = prod
        .product_name
        .as_deref()
        .or(chosen_item.name_complete.as_deref())
        .or(chosen_item.name.as_deref())?
        .trim()
        .to_string();
    if raw_name.is_empty() {
        return None;
    }

    let price_cents = (price_reais * 100.0).round() as i64;
    if price_cents <= 0 {
        return None;
    }
    let list_price_cents = list_price_reais.map(|lp| (lp * 100.0).round() as i64);

    let external_id = chosen_item
        .item_id
        .or(prod.product_id)
        .unwrap_or_default();
    if external_id.is_empty() {
        return None;
    }

    let ean = validate_ean(chosen_item.ean.as_deref());
    let pack = extract_pack_info(&raw_name);
    let per_base = compute_price_per_base_unit(price_cents, pack);

    let category = prod
        .categories
        .as_deref()
        .and_then(|c| c.first())
        .map(|s| s.trim_matches('/').replace('/', " > "));

    let rel_link = prod.link.or_else(|| prod.link_text.map(|lt| format!("/{lt}/p")));
    let product_url = rel_link.map(|rel| {
        if rel.starts_with("http") {
            rel
        } else if rel.starts_with('/') {
            format!("{}{}", store.base_url, rel)
        } else {
            format!("{}/{}", store.base_url, rel)
        }
    });

    let image_url = chosen_item
        .images
        .and_then(|imgs| imgs.into_iter().next())
        .and_then(|im| im.image_url);

    Some(ProductUpsertInput {
        store_id: store.id.to_string(),
        external_id,
        ean,
        normalized_name: normalize_text(&raw_name),
        raw_name,
        brand: prod.brand.map(|b| b.trim().to_string()),
        category,
        pack_qty: pack.map(|p| p.qty),
        pack_unit: pack.map(|p| p.unit.as_str().to_string()),
        price_cents,
        list_price_cents,
        price_per_base_unit: per_base.map(|u| u.value),
        base_unit_label: per_base.map(|u| u.label.to_string()),
        available: true,
        image_url,
        product_url,
        source: "vtex_api".to_string(),
        updated_at: now_iso.to_string(),
    })
}

pub fn normalize_tenda_product(
    store_id: &str,
    prod: TendaProduct,
    now_iso: &str,
) -> Option<ProductUpsertInput> {
    let raw_name = prod.name?.trim().to_string();
    if raw_name.is_empty() {
        return None;
    }
    let price = prod.price?;
    if !price.is_finite() || price <= 0.0 {
        return None;
    }
    let in_stock = prod.availability.as_deref() == Some("in_stock")
        || prod.total_stock.unwrap_or(0) > 0;
    if !in_stock {
        return None;
    }

    let price_cents = (price * 100.0).round() as i64;
    if price_cents <= 0 {
        return None;
    }

    let external_id = prod
        .sku
        .filter(|s| !s.is_empty())
        .or_else(|| {
            prod.id.map(|v| match v {
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            })
        })?;

    let ean = validate_ean(prod.barcode.as_deref());
    let pack = extract_pack_info(&raw_name);
    let per_base = compute_price_per_base_unit(price_cents, pack);

    Some(ProductUpsertInput {
        store_id: store_id.to_string(),
        external_id,
        ean,
        normalized_name: normalize_text(&raw_name),
        raw_name,
        brand: prod.brand.map(|b| b.trim().to_string()),
        category: prod.department.and_then(|d| d.name),
        pack_qty: pack.map(|p| p.qty),
        pack_unit: pack.map(|p| p.unit.as_str().to_string()),
        price_cents,
        list_price_cents: Some(price_cents),
        price_per_base_unit: per_base.map(|u| u.value),
        base_unit_label: per_base.map(|u| u.label.to_string()),
        available: true,
        image_url: prod.thumbnail,
        product_url: prod.url,
        source: "tenda_api".to_string(),
        updated_at: now_iso.to_string(),
    })
}

pub fn normalize_gpa_product(
    store_id: &str,
    prod: GpaProduct,
    now_iso: &str,
) -> Option<ProductUpsertInput> {
    if prod.stock == Some(false) {
        return None;
    }
    let raw_name = prod.name?.trim().to_string();
    if raw_name.is_empty() {
        return None;
    }
    let price = prod.price?;
    if !price.is_finite() || price <= 0.0 || price > 50000.0 {
        return None;
    }
    let price_cents = (price * 100.0).round() as i64;
    if price_cents <= 0 {
        return None;
    }

    let external_id = prod
        .sku
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            prod.id.map(|v| match v {
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            })
        })?;

    let pack = extract_pack_info(&raw_name);
    let per_base = compute_price_per_base_unit(price_cents, pack);
    let image_url = prod
        .product_images
        .and_then(|imgs| imgs.into_iter().next())
        .map(|u| {
            if u.starts_with("http") {
                u
            } else {
                format!("https://www.paodeacucar.com{u}")
            }
        });
    let product_url = prod.url_details.map(|u| {
        if u.starts_with("http") {
            u
        } else {
            format!("https://www.paodeacucar.com{u}")
        }
    });

    Some(ProductUpsertInput {
        store_id: store_id.to_string(),
        external_id: format!("gpa-{external_id}"),
        ean: None,
        normalized_name: normalize_text(&raw_name),
        raw_name,
        brand: prod.brand.map(|b| b.trim().to_string()).filter(|b| !b.is_empty()),
        category: Some("Supermercado".to_string()),
        pack_qty: pack.map(|p| p.qty),
        pack_unit: pack.map(|p| p.unit.as_str().to_string()),
        price_cents,
        list_price_cents: Some(price_cents),
        price_per_base_unit: per_base.map(|u| u.value),
        base_unit_label: per_base.map(|u| u.label.to_string()),
        available: true,
        image_url,
        product_url,
        source: "gpa_api".to_string(),
        updated_at: now_iso.to_string(),
    })
}

fn extract_category_slug(node: &VtexCategoryNode) -> Option<String> {
    if let Some(ref url) = node.url {
        let slug = url.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        if !slug.is_empty() {
            return Some(slug.to_string());
        }
    }
    node.name.as_ref().map(|n| {
        normalize_text(n)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-")
    })
}

#[derive(Clone)]
enum FetchTask {
    Query(String),
    Category {
        path_suffix: String,
        fq_path: String,
    },
}

fn build_is_url(
    store: &StoreConfig,
    region_id: Option<&str>,
    path_suffix: &str,
    query: Option<&str>,
    count: usize,
    page: usize,
) -> String {
    let mut url = format!(
        "{}/api/io/_v/api/intelligent-search/product_search{path_suffix}?count={count}&page={page}",
        store.base_url
    );
    if let Some(q) = query {
        url.push_str("&query=");
        url.push_str(&url_encode_component(q));
    }
    if store.hide_unavailable_items {
        url.push_str("&hideUnavailableItems=true");
    }
    if store.region_strategy == RegionStrategy::Query {
        if let Some(rid) = region_id {
            url.push_str("&region-id=");
            url.push_str(&url_encode_component(rid));
        }
    }
    url
}

async fn crawl_single_vtex_store(
    client: Client,
    db: Arc<Mutex<Connection>>,
    store: StoreConfig,
    mode: CrawlMode,
    max_pages: usize,
    queries: Vec<String>,
    count_per_query: usize,
) -> StoreCrawlReport {
    let t0 = Instant::now();
    let (region_id, _, reg_bytes, reg_reqs) =
        resolve_vtex_region_detail(&client, store.base_url, store.postal_code).await;
    let cookie_header = match (store.region_strategy, region_id.as_deref()) {
        (RegionStrategy::Cookie, Some(rid)) => {
            Some(format!("vtex_segment={}", build_vtex_segment_cookie(rid)))
        }
        _ => None,
    };

    let mut requests = reg_reqs;
    let mut bytes = reg_bytes;
    let mut tasks: Vec<FetchTask> = Vec::new();
    let mut categories_scanned = 0_usize;
    let is_deep = mode == CrawlMode::Deep;

    if matches!(mode, CrawlMode::Categories | CrawlMode::Hybrid | CrawlMode::Deep) {
        let depth = if is_deep { 3 } else { 2 };
        let sub_cap = if is_deep { 80_usize } else { 24_usize };
        let cat_url = format!("{}/api/catalog_system/pub/category/tree/{depth}", store.base_url);
        if let Ok((tree, b, r)) =
            fetch_json_with_retry::<Vec<VtexCategoryNode>>(&client, &cat_url, None, 1).await
        {
            requests += r;
            bytes += b;
            let mut sub_added = 0_usize;
            for node in tree {
                let name = node.name.as_deref().unwrap_or("");
                if !is_grocery_category(name) {
                    continue;
                }
                if let (Some(id1), Some(slug1)) = (node.id, extract_category_slug(&node)) {
                    categories_scanned += 1;
                    tasks.push(FetchTask::Category {
                        path_suffix: format!("/category-1/{slug1}"),
                        fq_path: format!("{id1}"),
                    });
                    if let Some(children2) = node.children {
                        for child2 in children2 {
                            if sub_added >= sub_cap {
                                break;
                            }
                            let name2 = child2.name.as_deref().unwrap_or("");
                            if !is_grocery_category(name2) {
                                continue;
                            }
                            if let (Some(id2), Some(slug2)) = (child2.id, extract_category_slug(&child2)) {
                                categories_scanned += 1;
                                sub_added += 1;
                                tasks.push(FetchTask::Category {
                                    path_suffix: format!("/category-1/{slug1}/category-2/{slug2}"),
                                    fq_path: format!("{id1}/{id2}"),
                                });
                                if is_deep {
                                    if let Some(children3) = child2.children {
                                        for child3 in children3 {
                                            if sub_added >= sub_cap {
                                                break;
                                            }
                                            let name3 = child3.name.as_deref().unwrap_or("");
                                            if !is_grocery_category(name3) {
                                                continue;
                                            }
                                            if let (Some(id3), Some(slug3)) = (child3.id, extract_category_slug(&child3)) {
                                                categories_scanned += 1;
                                                sub_added += 1;
                                                tasks.push(FetchTask::Category {
                                                    path_suffix: format!(
                                                        "/category-1/{slug1}/category-2/{slug2}/category-3/{slug3}"
                                                    ),
                                                    fq_path: format!("{id1}/{id2}/{id3}"),
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if matches!(mode, CrawlMode::Queries | CrawlMode::Hybrid | CrawlMode::Deep) || tasks.is_empty() {
        for q in queries {
            tasks.push(FetchTask::Query(q));
        }
    }

    let eff_concurrency = if is_deep { 2 } else { store.max_concurrency.max(1) };
    let eff_delay_ms = if is_deep {
        store.min_delay_ms.max(250)
    } else {
        store.min_delay_ms
    };
    let eff_pages = if is_deep {
        max_pages.clamp(5, 10)
    } else {
        max_pages.max(1)
    };
    let sem = Arc::new(Semaphore::new(eff_concurrency));
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let mut handles = Vec::with_capacity(tasks.len());
    for task in tasks {
        let client_c = client.clone();
        let sem_c = sem.clone();
        let rid_c = region_id.clone();
        let cookie_c = cookie_header.clone();
        let now_c = now_iso.clone();

        handles.push(tokio::spawn(async move {
            let _permit = sem_c.acquire().await.ok();
            let mut prods = Vec::new();
            let mut local_bytes = 0_i64;
            let mut local_reqs = 0_i64;

            match task {
                FetchTask::Query(q) => {
                    let url = build_is_url(
                        &store,
                        rid_c.as_deref(),
                        "/",
                        Some(&q),
                        count_per_query,
                        1,
                    );
                    if let Ok((parsed, b, r)) = fetch_json_with_retry::<VtexSearchResponse>(
                        &client_c,
                        &url,
                        cookie_c.as_deref(),
                        2,
                    )
                    .await
                    {
                        local_bytes += b;
                        local_reqs += r;
                        for p in parsed.products.unwrap_or_default() {
                            if let Some(norm) = normalize_vtex_product(&store, p, &now_c) {
                                prods.push(norm);
                            }
                        }
                    } else {
                        local_reqs += 1;
                    }
                    if eff_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(eff_delay_ms)).await;
                    }
                }
                FetchTask::Category {
                    path_suffix,
                    fq_path,
                } => {
                    let count = 50_usize;
                    let mut got_any_is = false;
                    for page in 1..=eff_pages {
                        let url = build_is_url(&store, rid_c.as_deref(), &path_suffix, None, count, page);
                        match fetch_json_with_retry::<VtexSearchResponse>(
                            &client_c,
                            &url,
                            cookie_c.as_deref(),
                            1,
                        )
                        .await
                        {
                            Ok((parsed, b, r)) => {
                                local_bytes += b;
                                local_reqs += r;
                                let list = parsed.products.unwrap_or_default();
                                let fetched = list.len();
                                if fetched > 0 {
                                    got_any_is = true;
                                }
                                for p in list {
                                    if let Some(norm) = normalize_vtex_product(&store, p, &now_c) {
                                        prods.push(norm);
                                    }
                                }
                                let total = parsed.records_filtered.unwrap_or(0);
                                if fetched == 0 || fetched < count || (total > 0 && page * count >= total) {
                                    break;
                                }
                            }
                            Err(_) => {
                                local_reqs += 1;
                                break;
                            }
                        }
                        if eff_delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(eff_delay_ms)).await;
                        }
                    }

                    if !got_any_is {
                        let leg_url = format!(
                            "{}/api/catalog_system/pub/products/search?fq=C:/{fq_path}/&_from=0&_to=49",
                            store.base_url
                        );
                        if let Ok((list, b, r)) = fetch_json_with_retry::<Vec<VtexProduct>>(
                            &client_c,
                            &leg_url,
                            cookie_c.as_deref(),
                            1,
                        )
                        .await
                        {
                            local_bytes += b;
                            local_reqs += r;
                            for p in list {
                                if let Some(norm) = normalize_vtex_product(&store, p, &now_c) {
                                    prods.push(norm);
                                }
                            }
                        }
                    }
                }
            }

            (prods, local_bytes, local_reqs)
        }));
    }

    let mut dedup: HashMap<String, ProductUpsertInput> = HashMap::new();
    for h in handles {
        if let Ok((prods, b, r)) = h.await {
            requests += r;
            bytes += b;
            for p in prods {
                dedup.insert(p.external_id.clone(), p);
            }
        }
    }

    let items: Vec<ProductUpsertInput> = dedup.into_values().collect();
    let item_len = items.len();
    let store_id = store.id.to_string();
    let rid_clone = region_id.clone();
    let now_clone = now_iso.clone();

    let db_res = tokio::task::spawn_blocking(move || {
        let mut conn = db.lock().expect("db lock poisoned");
        let (upserted, history_logged) = upsert_products_batch(&mut conn, &items)?;
        update_store_crawl_meta(&conn, &store_id, rid_clone.as_deref(), &now_clone)?;
        Ok::<(i64, i64), rusqlite::Error>((upserted, history_logged))
    })
    .await;

    let (products_upserted, history_logged, db_err) = match db_res {
        Ok(Ok((u, h))) => (u, h, None),
        Ok(Err(e)) => (0, 0, Some(e.to_string())),
        Err(e) => (0, 0, Some(e.to_string())),
    };

    let error = db_err.or_else(|| {
        if item_len == 0 {
            Some("Nenhum produto disponivel retornado".to_string())
        } else {
            None
        }
    });

    StoreCrawlReport {
        store_id: store.id.to_string(),
        city_id: store.city_id.to_string(),
        store_name: store.name.to_string(),
        region_id,
        categories_scanned,
        requests,
        bytes,
        products_upserted,
        history_logged,
        duration_ms: t0.elapsed().as_millis() as i64,
        error,
    }
}

async fn crawl_tenda_store(
    client: Client,
    db: Arc<Mutex<Connection>>,
    store: StoreConfig,
    mode: CrawlMode,
    max_pages: usize,
    queries: Vec<String>,
) -> StoreCrawlReport {
    let t0 = Instant::now();
    let mut requests = 0_i64;
    let mut bytes = 0_i64;
    let mut categories_scanned = 0_usize;

    #[derive(Clone)]
    enum TendaTask {
        Dept(i64),
        Query(String),
    }

    let mut tasks = Vec::new();
    let is_deep = mode == CrawlMode::Deep;
    if matches!(mode, CrawlMode::Categories | CrawlMode::Hybrid | CrawlMode::Deep) {
        let dept_url = format!("{}/api/public/store/departments", store.base_url);
        if let Ok((depts, b, r)) =
            fetch_json_with_retry::<Vec<TendaDepartment>>(&client, &dept_url, None, 1).await
        {
            requests += r;
            bytes += b;
            for d in depts {
                let name = d.name.as_deref().unwrap_or("");
                if is_grocery_category(name) {
                    if let Some(id) = d.id {
                        categories_scanned += 1;
                        tasks.push(TendaTask::Dept(id));
                    }
                }
            }
        }
    }

    if matches!(mode, CrawlMode::Queries | CrawlMode::Hybrid | CrawlMode::Deep) || tasks.is_empty() {
        for q in queries {
            tasks.push(TendaTask::Query(q));
        }
    }

    let eff_concurrency = if is_deep { 2 } else { store.max_concurrency.max(1) };
    let eff_delay_ms = if is_deep { store.min_delay_ms.max(250) } else { store.min_delay_ms };
    let sem = Arc::new(Semaphore::new(eff_concurrency));
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let mut handles = Vec::with_capacity(tasks.len());
    for task in tasks {
        let client_c = client.clone();
        let sem_c = sem.clone();
        let now_c = now_iso.clone();

        handles.push(tokio::spawn(async move {
            let _permit = sem_c.acquire().await.ok();
            let mut prods = Vec::new();
            let mut local_bytes = 0_i64;
            let mut local_reqs = 0_i64;

            match task {
                TendaTask::Dept(dept_id) => {
                    let seeds: &[&str] = if is_deep { &["a", "e", "o", "i"] } else { &["a", "e"] };
                    for &seed in seeds {
                        let pages_for_seed = if is_deep {
                            max_pages.clamp(5, 10)
                        } else if seed == "a" {
                            max_pages.clamp(1, 6)
                        } else {
                            max_pages.clamp(1, 3)
                        };
                        for page in 1..=pages_for_seed {
                            let url = format!(
                                "{}/api/public/store/search?query={seed}&department={dept_id}&page={page}&size=20",
                                store.base_url
                            );
                            match fetch_json_with_retry::<TendaSearchResponse>(&client_c, &url, None, 1)
                                .await
                            {
                                Ok((parsed, b, r)) => {
                                    local_bytes += b;
                                    local_reqs += r;
                                    let list = parsed.products.unwrap_or_default();
                                    let empty = list.is_empty();
                                    for p in list {
                                        if let Some(norm) =
                                            normalize_tenda_product(store.id, p, &now_c)
                                        {
                                            prods.push(norm);
                                        }
                                    }
                                    let total_pages = parsed.total_pages.unwrap_or(1);
                                    if empty || page >= total_pages {
                                        break;
                                    }
                                }
                                Err(_) => {
                                    local_reqs += 1;
                                    break;
                                }
                            }
                            if eff_delay_ms > 0 {
                                tokio::time::sleep(Duration::from_millis(eff_delay_ms)).await;
                            }
                        }
                    }
                }
                TendaTask::Query(q) => {
                    let url = format!(
                        "{}/api/public/store/search?query={}&page=1&size=20",
                        store.base_url,
                        url_encode_component(&q)
                    );
                    if let Ok((parsed, b, r)) =
                        fetch_json_with_retry::<TendaSearchResponse>(&client_c, &url, None, 2).await
                    {
                        local_bytes += b;
                        local_reqs += r;
                        for p in parsed.products.unwrap_or_default() {
                            if let Some(norm) = normalize_tenda_product(store.id, p, &now_c) {
                                prods.push(norm);
                            }
                        }
                    } else {
                        local_reqs += 1;
                    }
                    if eff_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(eff_delay_ms)).await;
                    }
                }
            }

            (prods, local_bytes, local_reqs)
        }));
    }

    let mut dedup: HashMap<String, ProductUpsertInput> = HashMap::new();
    for h in handles {
        if let Ok((prods, b, r)) = h.await {
            requests += r;
            bytes += b;
            for p in prods {
                dedup.insert(p.external_id.clone(), p);
            }
        }
    }

    let items: Vec<ProductUpsertInput> = dedup.into_values().collect();
    let item_len = items.len();
    let store_id = store.id.to_string();
    let now_clone = now_iso.clone();

    let db_res = tokio::task::spawn_blocking(move || {
        let mut conn = db.lock().expect("db lock poisoned");
        let (upserted, history_logged) = upsert_products_batch(&mut conn, &items)?;
        update_store_crawl_meta(&conn, &store_id, Some("tenda-public-rest"), &now_clone)?;
        Ok::<(i64, i64), rusqlite::Error>((upserted, history_logged))
    })
    .await;

    let (products_upserted, history_logged, db_err) = match db_res {
        Ok(Ok((u, h))) => (u, h, None),
        Ok(Err(e)) => (0, 0, Some(e.to_string())),
        Err(e) => (0, 0, Some(e.to_string())),
    };

    let error = db_err.or_else(|| {
        if item_len == 0 {
            Some("Nenhum produto disponivel retornado".to_string())
        } else {
            None
        }
    });

    StoreCrawlReport {
        store_id: store.id.to_string(),
        city_id: store.city_id.to_string(),
        store_name: store.name.to_string(),
        region_id: Some("tenda-public-rest".to_string()),
        categories_scanned,
        requests,
        bytes,
        products_upserted,
        history_logged,
        duration_ms: t0.elapsed().as_millis() as i64,
        error,
    }
}

fn decode_html_entities_basic(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&aacute;", "á")
        .replace("&Aacute;", "Á")
        .replace("&agrave;", "à")
        .replace("&acirc;", "â")
        .replace("&atilde;", "ã")
        .replace("&Atilde;", "Ã")
        .replace("&eacute;", "é")
        .replace("&Eacute;", "É")
        .replace("&ecirc;", "ê")
        .replace("&iacute;", "í")
        .replace("&Iacute;", "Í")
        .replace("&oacute;", "ó")
        .replace("&Oacute;", "Ó")
        .replace("&ocirc;", "ô")
        .replace("&otilde;", "õ")
        .replace("&Otilde;", "Õ")
        .replace("&uacute;", "ú")
        .replace("&Uacute;", "Ú")
        .replace("&ccedil;", "ç")
        .replace("&Ccedil;", "Ç")
        .replace("&nbsp;", " ")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn make_html_product(
    store_id: &str,
    external_id: String,
    raw_name: String,
    price_cents: i64,
    category: Option<String>,
    product_url: Option<String>,
    source: &str,
    now_iso: &str,
) -> Option<ProductUpsertInput> {
    let clean_name = decode_html_entities_basic(&raw_name);
    if clean_name.is_empty() || price_cents <= 0 {
        return None;
    }
    let pack = extract_pack_info(&clean_name);
    let per_base = compute_price_per_base_unit(price_cents, pack);
    Some(ProductUpsertInput {
        store_id: store_id.to_string(),
        external_id,
        ean: None,
        normalized_name: normalize_text(&clean_name),
        raw_name: clean_name,
        brand: None,
        category,
        pack_qty: pack.map(|p| p.qty),
        pack_unit: pack.map(|p| p.unit.as_str().to_string()),
        price_cents,
        list_price_cents: Some(price_cents),
        price_per_base_unit: per_base.map(|u| u.value),
        base_unit_label: per_base.map(|u| u.label.to_string()),
        available: true,
        image_url: None,
        product_url,
        source: source.to_string(),
        updated_at: now_iso.to_string(),
    })
}

fn parse_pt_price_cents(raw: &str) -> Option<i64> {
    let norm = raw.trim().replace('.', "").replace(',', ".");
    let val = norm.parse::<f64>().ok()?;
    if !val.is_finite() || val <= 0.0 || val > 50000.0 {
        return None;
    }
    Some((val * 100.0).round() as i64)
}

pub fn parse_jacomar_ofertas_html(
    store_id: &str,
    html: &str,
    now_iso: &str,
) -> Vec<ProductUpsertInput> {
    static RE_CARD: OnceLock<Regex> = OnceLock::new();
    let re = RE_CARD.get_or_init(|| {
        Regex::new(r#"(?is)<span[^>]*class="[^"]*categoria[^"]*"[^>]*>(.*?)</span>.*?<h4>(.*?)</h4>.*?<p[^>]*class="v-2"[^>]*>.*?<span[^>]*class="span-1"[^>]*>(\d{1,4}[.,]\d{2})</span>"#).unwrap()
    });
    let mut out = Vec::new();
    for cap in re.captures_iter(html) {
        let cat = decode_html_entities_basic(&cap[1]);
        let name = cap[2].trim().to_string();
        if let Some(price_cents) = parse_pt_price_cents(&cap[3]) {
            let ext_id = format!("jac-{}", &sha256_hex(name.as_bytes())[..12]);
            if let Some(p) = make_html_product(
                store_id,
                ext_id,
                name,
                price_cents,
                Some(cat),
                Some("https://www.jacomar.com.br/ofertas".to_string()),
                "html_tabloid",
                now_iso,
            ) {
                out.push(p);
            }
        }
    }
    out
}

pub fn parse_higa_ofertas_html(
    store_id: &str,
    html: &str,
    now_iso: &str,
) -> Vec<ProductUpsertInput> {
    static RE_CARD: OnceLock<Regex> = OnceLock::new();
    let re = RE_CARD.get_or_init(|| {
        Regex::new(r#"(?is)<h3[^>]*class="[^"]*fw-bold[^"]*"[^>]*>(.*?)</h3>.*?<span[^>]*class="[^"]*fw-bolder[^"]*"[^>]*>\s*R\$\s*(\d{1,4}[.,]\d{2})"#).unwrap()
    });
    let mut out = Vec::new();
    for cap in re.captures_iter(html) {
        let name = cap[1].trim().to_string();
        if let Some(price_cents) = parse_pt_price_cents(&cap[2]) {
            let ext_id = format!("higa-{}", &sha256_hex(name.as_bytes())[..12]);
            if let Some(p) = make_html_product(
                store_id,
                ext_id,
                name,
                price_cents,
                Some("Tabloide Higa".to_string()),
                Some("https://www.higa.com.br/".to_string()),
                "html_tabloid",
                now_iso,
            ) {
                out.push(p);
            }
        }
    }
    out
}

pub fn parse_tauste_magento_html(
    store_id: &str,
    html: &str,
    now_iso: &str,
) -> Vec<ProductUpsertInput> {
    static RE_CARD: OnceLock<Regex> = OnceLock::new();
    let re = RE_CARD.get_or_init(|| {
        Regex::new(r#"(?is)<strong[^>]*class="product-item-name"[^>]*>\s*<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>.*?data-product-id="(\d+)".*?data-price-amount="(\d+(?:\.\d+)?)""#).unwrap()
    });
    let mut out = Vec::new();
    for cap in re.captures_iter(html) {
        let url = cap[1].trim().to_string();
        let name = cap[2].trim().to_string();
        let pid = cap[3].trim().to_string();
        if let Ok(val) = cap[4].parse::<f64>() {
            if val.is_finite() && val > 0.0 && val < 50000.0 {
                let price_cents = (val * 100.0).round() as i64;
                if let Some(p) = make_html_product(
                    store_id,
                    format!("tauste-{pid}"),
                    name,
                    price_cents,
                    Some("Tauste".to_string()),
                    Some(url),
                    "html_magento",
                    now_iso,
                ) {
                    out.push(p);
                }
            }
        }
    }
    out
}

async fn crawl_html_store(
    client: Client,
    db: Arc<Mutex<Connection>>,
    store: StoreConfig,
) -> StoreCrawlReport {
    let t0 = Instant::now();
    let urls: Vec<String> = match store.adapter {
        StoreAdapter::HtmlFlyerJacomar => vec![format!("{}/ofertas", store.base_url)],
        StoreAdapter::HtmlFlyerHiga => vec![format!("{}/", store.base_url)],
        StoreAdapter::HtmlMagentoTauste => vec![format!("{}/campinas1/", store.base_url)],
        _ => Vec::new(),
    };

    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut requests = 0_i64;
    let mut bytes = 0_i64;
    let mut dedup: HashMap<String, ProductUpsertInput> = HashMap::new();

    for url in &urls {
        let mut html_opt = None;
        for attempt in 0..=1 {
            requests += 1;
            if let Ok(resp) = client
                .get(url)
                .header(USER_AGENT, DEFAULT_UA)
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(text) = resp.text().await {
                        html_opt = Some(text);
                        break;
                    }
                }
            }
            if attempt == 0 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
        let Some(html) = html_opt else {
            continue;
        };
        bytes += html.len() as i64;
        let parsed = match store.adapter {
            StoreAdapter::HtmlFlyerJacomar => parse_jacomar_ofertas_html(store.id, &html, &now_iso),
            StoreAdapter::HtmlFlyerHiga => parse_higa_ofertas_html(store.id, &html, &now_iso),
            StoreAdapter::HtmlMagentoTauste => parse_tauste_magento_html(store.id, &html, &now_iso),
            _ => Vec::new(),
        };
        for p in parsed {
            dedup.insert(p.external_id.clone(), p);
        }
        if store.min_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(store.min_delay_ms)).await;
        }
    }

    let items: Vec<ProductUpsertInput> = dedup.into_values().collect();
    let item_len = items.len();
    let store_id = store.id.to_string();
    let now_clone = now_iso.clone();

    let db_res = tokio::task::spawn_blocking(move || {
        let mut conn = db.lock().expect("db lock poisoned");
        let (upserted, history_logged) = upsert_products_batch(&mut conn, &items)?;
        update_store_crawl_meta(&conn, &store_id, Some("html-public"), &now_clone)?;
        Ok::<(i64, i64), rusqlite::Error>((upserted, history_logged))
    })
    .await;

    let (products_upserted, history_logged, db_err) = match db_res {
        Ok(Ok((u, h))) => (u, h, None),
        Ok(Err(e)) => (0, 0, Some(e.to_string())),
        Err(e) => (0, 0, Some(e.to_string())),
    };

    let error = db_err.or_else(|| {
        if item_len == 0 {
            Some("Nenhum produto encontrado no HTML publico".to_string())
        } else {
            None
        }
    });

    StoreCrawlReport {
        store_id: store.id.to_string(),
        city_id: store.city_id.to_string(),
        store_name: store.name.to_string(),
        region_id: Some("html-public".to_string()),
        categories_scanned: urls.len(),
        requests,
        bytes,
        products_upserted,
        history_logged,
        duration_ms: t0.elapsed().as_millis() as i64,
        error,
    }
}

async fn crawl_gpa_store(
    client: Client,
    db: Arc<Mutex<Connection>>,
    store: StoreConfig,
    mode: CrawlMode,
    max_pages: usize,
    queries: Vec<String>,
) -> StoreCrawlReport {
    let t0 = Instant::now();
    let is_deep = mode == CrawlMode::Deep;
    let eff_concurrency = if is_deep { 2 } else { store.max_concurrency.max(1) };
    let eff_delay_ms = if is_deep { store.min_delay_ms.max(250) } else { store.min_delay_ms };
    let sem = Arc::new(Semaphore::new(eff_concurrency));
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let pages_cap = if is_deep { max_pages.clamp(4, 6) } else { max_pages.clamp(1, 3) };
    let categories_scanned = queries.len();

    let mut handles = Vec::with_capacity(queries.len());
    for q in queries {
        let client_c = client.clone();
        let sem_c = sem.clone();
        let now_c = now_iso.clone();

        handles.push(tokio::spawn(async move {
            let _permit = sem_c.acquire().await.ok();
            let mut prods = Vec::new();
            let mut local_bytes = 0_i64;
            let mut local_reqs = 0_i64;

            let endpoint = format!("{}/pa/search/search", store.base_url);
            for page in 1..=pages_cap {
                let body = serde_json::json!({
                    "terms": q,
                    "page": page,
                    "resultsPerPage": 36,
                    "storeId": 461,
                    "sortBy": "relevance",
                    "department": "ecom",
                    "customerPlus": true
                });
                match post_json_with_retry::<_, GpaSearchResponse>(
                    &client_c,
                    &endpoint,
                    &body,
                    Some("https://www.paodeacucar.com"),
                    1,
                )
                .await
                {
                    Ok((parsed, b, r)) => {
                        local_bytes += b;
                        local_reqs += r;
                        let list = parsed.products.unwrap_or_default();
                        let fetched = list.len();
                        for p in list {
                            if let Some(norm) = normalize_gpa_product(store.id, p, &now_c) {
                                prods.push(norm);
                            }
                        }
                        let total = parsed.total_products.unwrap_or(0);
                        if fetched < 15 || (total > 0 && page * 36 >= total) {
                            break;
                        }
                    }
                    Err(_) => {
                        local_reqs += 1;
                        break;
                    }
                }
                if eff_delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(eff_delay_ms)).await;
                }
            }

            (prods, local_bytes, local_reqs)
        }));
    }

    let mut requests = 0_i64;
    let mut bytes = 0_i64;
    let mut dedup: HashMap<String, ProductUpsertInput> = HashMap::new();
    for h in handles {
        if let Ok((prods, b, r)) = h.await {
            requests += r;
            bytes += b;
            for p in prods {
                dedup.insert(p.external_id.clone(), p);
            }
        }
    }

    let items: Vec<ProductUpsertInput> = dedup.into_values().collect();
    let item_len = items.len();
    let store_id = store.id.to_string();
    let now_clone = now_iso.clone();

    let db_res = tokio::task::spawn_blocking(move || {
        let mut conn = db.lock().expect("db lock poisoned");
        let (upserted, history_logged) = upsert_products_batch(&mut conn, &items)?;
        update_store_crawl_meta(&conn, &store_id, Some("gpa-store-461"), &now_clone)?;
        Ok::<(i64, i64), rusqlite::Error>((upserted, history_logged))
    })
    .await;

    let (products_upserted, history_logged, db_err) = match db_res {
        Ok(Ok((u, h))) => (u, h, None),
        Ok(Err(e)) => (0, 0, Some(e.to_string())),
        Err(e) => (0, 0, Some(e.to_string())),
    };

    let error = db_err.or_else(|| {
        if item_len == 0 {
            Some("Nenhum produto retornado na API GPA".to_string())
        } else {
            None
        }
    });

    StoreCrawlReport {
        store_id: store.id.to_string(),
        city_id: store.city_id.to_string(),
        store_name: store.name.to_string(),
        region_id: Some("gpa-store-461".to_string()),
        categories_scanned,
        requests,
        bytes,
        products_upserted,
        history_logged,
        duration_ms: t0.elapsed().as_millis() as i64,
        error,
    }
}

pub async fn crawl_city(
    db: Arc<Mutex<Connection>>,
    city_id: Option<&str>,
    mode: CrawlMode,
    max_pages: usize,
    custom_queries: Option<Vec<String>>,
) -> Result<CrawlReport, String> {
    let stores = stores_for_city(city_id);
    if stores.is_empty() {
        return Err(format!("Nenhuma loja configurada para '{city_id:?}'"));
    }

    let effective_city = city_id.unwrap_or("all").to_string();
    let queries: Vec<String> = custom_queries.unwrap_or_else(|| {
        CESTA_BASICA_QUERIES.iter().map(|s| s.to_string()).collect()
    });

    {
        let db_c = db.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = db_c.lock().expect("db lock poisoned");
            seed_stores_and_coupons(&mut conn, ALL_STORES)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    }

    let client = build_http_client().map_err(|e| e.to_string())?;
    let started_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let t0 = Instant::now();

    let store_sem = Arc::new(Semaphore::new(6));
    let mut handles = Vec::with_capacity(stores.len());
    for store in stores {
        let client_c = client.clone();
        let db_c = db.clone();
        let q_c = queries.clone();
        let sem_c = store_sem.clone();
        handles.push(tokio::spawn(async move {
            let _permit = sem_c.acquire().await.ok();
            match store.adapter {
                StoreAdapter::Vtex => {
                    crawl_single_vtex_store(client_c, db_c, store, mode, max_pages, q_c, 16).await
                }
                StoreAdapter::TendaRest => {
                    crawl_tenda_store(client_c, db_c, store, mode, max_pages, q_c).await
                }
                StoreAdapter::GpaSearch => {
                    crawl_gpa_store(client_c, db_c, store, mode, max_pages, q_c).await
                }
                StoreAdapter::HtmlFlyerJacomar
                | StoreAdapter::HtmlFlyerHiga
                | StoreAdapter::HtmlMagentoTauste => crawl_html_store(client_c, db_c, store).await,
            }
        }));
    }

    let mut store_reports = Vec::new();
    for h in handles {
        match h.await {
            Ok(rep) => store_reports.push(rep),
            Err(e) => return Err(e.to_string()),
        }
    }

    let finished_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let duration_ms = t0.elapsed().as_millis() as i64;
    let requests_count: i64 = store_reports.iter().map(|r| r.requests).sum();
    let bytes_downloaded: i64 = store_reports.iter().map(|r| r.bytes).sum();
    let products_upserted: i64 = store_reports.iter().map(|r| r.products_upserted).sum();
    let history_logged: i64 = store_reports.iter().map(|r| r.history_logged).sum();
    let stores_ok: i64 = store_reports.iter().filter(|r| r.products_upserted > 0).count() as i64;
    let peak_rss_mb = current_peak_rss_mb();
    let status = if stores_ok as usize == store_reports.len() {
        "ok"
    } else if stores_ok > 0 {
        "partial"
    } else {
        "failed"
    };

    let run = CrawlRunInput {
        city_id: effective_city.clone(),
        crawl_mode: mode.as_str().to_string(),
        started_at: started_at.clone(),
        finished_at: finished_at.clone(),
        duration_ms,
        requests_count,
        bytes_downloaded,
        products_upserted,
        peak_rss_mb,
        stores_ok,
        status: status.to_string(),
    };

    tokio::task::spawn_blocking(move || {
        let conn = db.lock().expect("db lock poisoned");
        record_crawl_run(&conn, &run)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;

    Ok(CrawlReport {
        city_id: effective_city,
        mode: mode.as_str().to_string(),
        started_at,
        finished_at,
        duration_ms,
        requests_count,
        bytes_downloaded,
        products_upserted,
        history_logged,
        peak_rss_mb,
        stores_ok,
        stores: store_reports,
    })
}

pub async fn check_city_ceps(city_id: &str) -> Result<CityCepCheckReport, String> {
    let city = find_city(city_id).ok_or_else(|| format!("Cidade desconhecida: {city_id}"))?;
    let stores = stores_for_city(Some(city.id));
    let client = build_http_client().map_err(|e| e.to_string())?;

    let mut store_reports = Vec::with_capacity(stores.len());
    for store in stores {
        if matches!(
            store.adapter,
            StoreAdapter::HtmlFlyerJacomar
                | StoreAdapter::HtmlFlyerHiga
                | StoreAdapter::HtmlMagentoTauste
        ) {
            let probes = city
                .sample_neighborhoods
                .iter()
                .map(|&(neighborhood, cep)| NeighborhoodProbe {
                    neighborhood: neighborhood.to_string(),
                    postal_code: cep.to_string(),
                    region_id: Some("html-public (ofertas por cidade)".to_string()),
                    sellers: vec!["html-public".to_string()],
                    sample_product: None,
                    sample_price_cents: None,
                })
                .collect();
            store_reports.push(StoreCepCheckReport {
                store_id: store.id.to_string(),
                store_name: store.name.to_string(),
                region_varies_by_cep: false,
                price_varies_by_cep: false,
                probes,
            });
            continue;
        }
        if store.adapter == StoreAdapter::GpaSearch {
            let endpoint = format!("{}/pa/search/search", store.base_url);
            let body = serde_json::json!({
                "terms": "arroz 5kg",
                "page": 1,
                "resultsPerPage": 3,
                "storeId": 461,
                "sortBy": "relevance",
                "department": "ecom",
                "customerPlus": true
            });
            let mut sample_product = None;
            let mut sample_price_cents = None;
            if let Ok((parsed, _, _)) = post_json_with_retry::<_, GpaSearchResponse>(
                &client,
                &endpoint,
                &body,
                Some("https://www.paodeacucar.com"),
                1,
            )
            .await
            {
                let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                for p in parsed.products.unwrap_or_default() {
                    if let Some(norm) = normalize_gpa_product(store.id, p, &now_iso) {
                        sample_product = Some(norm.raw_name);
                        sample_price_cents = Some(norm.price_cents);
                        break;
                    }
                }
            }
            let probes = city
                .sample_neighborhoods
                .iter()
                .map(|&(neighborhood, cep)| NeighborhoodProbe {
                    neighborhood: neighborhood.to_string(),
                    postal_code: cep.to_string(),
                    region_id: Some("gpa-store-461 (API pública GPA)".to_string()),
                    sellers: vec!["gpa-ecom".to_string()],
                    sample_product: sample_product.clone(),
                    sample_price_cents,
                })
                .collect();
            store_reports.push(StoreCepCheckReport {
                store_id: store.id.to_string(),
                store_name: store.name.to_string(),
                region_varies_by_cep: false,
                price_varies_by_cep: false,
                probes,
            });
            continue;
        }

        if store.adapter == StoreAdapter::TendaRest {
            let url = format!(
                "{}/api/public/store/search?query={}&page=1&size=3",
                store.base_url,
                url_encode_component("arroz 5kg")
            );
            let mut sample_product = None;
            let mut sample_price_cents = None;
            if let Ok((parsed, _, _)) =
                fetch_json_with_retry::<TendaSearchResponse>(&client, &url, None, 1).await
            {
                let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                for p in parsed.products.unwrap_or_default() {
                    if let Some(norm) = normalize_tenda_product(store.id, p, &now_iso) {
                        sample_product = Some(norm.raw_name);
                        sample_price_cents = Some(norm.price_cents);
                        break;
                    }
                }
            }

            let probes = city
                .sample_neighborhoods
                .iter()
                .map(|&(neighborhood, cep)| NeighborhoodProbe {
                    neighborhood: neighborhood.to_string(),
                    postal_code: cep.to_string(),
                    region_id: Some("tenda-public-rest (API nacional única)".to_string()),
                    sellers: vec!["tenda-rest".to_string()],
                    sample_product: sample_product.clone(),
                    sample_price_cents,
                })
                .collect();

            store_reports.push(StoreCepCheckReport {
                store_id: store.id.to_string(),
                store_name: store.name.to_string(),
                region_varies_by_cep: false,
                price_varies_by_cep: false,
                probes,
            });
            continue;
        }

        let mut handles = Vec::new();
        for &(neighborhood, cep) in city.sample_neighborhoods {
            let client_c = client.clone();
            handles.push(tokio::spawn(async move {
                let (region_id, sellers, _, _) =
                    resolve_vtex_region_detail(&client_c, store.base_url, cep).await;
                let cookie_header = match (store.region_strategy, region_id.as_deref()) {
                    (RegionStrategy::Cookie, Some(rid)) => {
                        Some(format!("vtex_segment={}", build_vtex_segment_cookie(rid)))
                    }
                    _ => None,
                };
                let url = build_is_url(
                    &store,
                    region_id.as_deref(),
                    "/",
                    Some("arroz 5kg"),
                    3,
                    1,
                );
                let mut sample_product: Option<String> = None;
                let mut sample_price_cents: Option<i64> = None;

                if let Ok((parsed, _, _)) = fetch_json_with_retry::<VtexSearchResponse>(
                    &client_c,
                    &url,
                    cookie_header.as_deref(),
                    1,
                )
                .await
                {
                    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                    for p in parsed.products.unwrap_or_default() {
                        if let Some(norm) = normalize_vtex_product(&store, p, &now_iso) {
                            sample_product = Some(norm.raw_name);
                            sample_price_cents = Some(norm.price_cents);
                            break;
                        }
                    }
                }

                NeighborhoodProbe {
                    neighborhood: neighborhood.to_string(),
                    postal_code: cep.to_string(),
                    region_id,
                    sellers,
                    sample_product,
                    sample_price_cents,
                }
            }));
        }

        let mut probes = Vec::new();
        for h in handles {
            if let Ok(p) = h.await {
                probes.push(p);
            }
        }

        let distinct_regions: std::collections::HashSet<&str> = probes
            .iter()
            .filter_map(|p| p.region_id.as_deref())
            .collect();
        let distinct_prices: std::collections::HashSet<i64> =
            probes.iter().filter_map(|p| p.sample_price_cents).collect();

        store_reports.push(StoreCepCheckReport {
            store_id: store.id.to_string(),
            store_name: store.name.to_string(),
            region_varies_by_cep: distinct_regions.len() > 1,
            price_varies_by_cep: distinct_prices.len() > 1,
            probes,
        });
    }

    Ok(CityCepCheckReport {
        city_id: city.id.to_string(),
        city_name: format!("{} - {}", city.name, city.state),
        stores: store_reports,
    })
}

pub async fn fetch_on_demand_query(
    db: Arc<Mutex<Connection>>,
    city_id: &str,
    query: &str,
) -> Result<i64, String> {
    fetch_on_demand_query_for_stores(db, city_id, query, None).await
}

pub async fn fetch_on_demand_query_for_stores(
    db: Arc<Mutex<Connection>>,
    city_id: &str,
    query: &str,
    only_store_ids: Option<&[String]>,
) -> Result<i64, String> {
    let clean_query = query.trim().to_string();
    if clean_query.len() < 3 {
        return Ok(0);
    }

    let stores: Vec<StoreConfig> = stores_for_city(Some(city_id))
        .into_iter()
        .filter(|s| {
            matches!(
                s.adapter,
                StoreAdapter::Vtex | StoreAdapter::TendaRest | StoreAdapter::GpaSearch
            ) && only_store_ids
                .map(|ids| ids.iter().any(|id| id == s.id))
                .unwrap_or(true)
        })
        .collect();
    if stores.is_empty() {
        return Ok(0);
    }

    let saved_regions: HashMap<String, String> = {
        let db_c = db.clone();
        let cid = city_id.to_string();
        tokio::task::spawn_blocking(move || {
            let conn = db_c.lock().expect("db lock poisoned");
            let mut map = HashMap::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT id, region_id FROM stores WHERE city_id = ?1 AND region_id IS NOT NULL",
            ) {
                if let Ok(rows) = stmt.query_map(rusqlite::params![cid], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                }) {
                    for row in rows.flatten() {
                        if !matches!(
                            row.1.as_str(),
                            "none" | "html-public" | "tenda-public-rest" | "gpa-store-461"
                        ) {
                            map.insert(row.0, row.1);
                        }
                    }
                }
            }
            map
        })
        .await
        .map_err(|e| e.to_string())?
    };

    let client = build_fast_http_client().map_err(|e| e.to_string())?;
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut handles = Vec::with_capacity(stores.len());

    for store in stores {
        let client_c = client.clone();
        let q_c = clean_query.clone();
        let now_c = now_iso.clone();
        let rid_opt = saved_regions.get(store.id).cloned();

        handles.push(tokio::spawn(async move {
            let mut out = Vec::new();
            match store.adapter {
                StoreAdapter::Vtex => {
                    let cookie_header = match (store.region_strategy, rid_opt.as_deref()) {
                        (RegionStrategy::Cookie, Some(rid)) => {
                            Some(format!("vtex_segment={}", build_vtex_segment_cookie(rid)))
                        }
                        _ => None,
                    };
                    let url = build_is_url(&store, rid_opt.as_deref(), "/", Some(&q_c), 12, 1);
                    if let Ok((parsed, _, _)) = fetch_json_with_retry::<VtexSearchResponse>(
                        &client_c,
                        &url,
                        cookie_header.as_deref(),
                        0,
                    )
                    .await
                    {
                        for p in parsed.products.unwrap_or_default() {
                            if let Some(norm) = normalize_vtex_product(&store, p, &now_c) {
                                out.push(norm);
                            }
                        }
                    }
                }
                StoreAdapter::TendaRest => {
                    let url = format!(
                        "{}/api/public/store/search?query={}&page=1&size=12",
                        store.base_url,
                        url_encode_component(&q_c)
                    );
                    if let Ok((parsed, _, _)) =
                        fetch_json_with_retry::<TendaSearchResponse>(&client_c, &url, None, 0).await
                    {
                        for p in parsed.products.unwrap_or_default() {
                            if let Some(norm) = normalize_tenda_product(store.id, p, &now_c) {
                                out.push(norm);
                            }
                        }
                    }
                }
                StoreAdapter::GpaSearch => {
                    let endpoint = format!("{}/pa/search/search", store.base_url);
                    let body = serde_json::json!({
                        "terms": q_c,
                        "page": 1,
                        "resultsPerPage": 12,
                        "storeId": 461,
                        "sortBy": "relevance",
                        "department": "ecom",
                        "customerPlus": true
                    });
                    if let Ok((parsed, _, _)) = post_json_with_retry::<_, GpaSearchResponse>(
                        &client_c,
                        &endpoint,
                        &body,
                        Some("https://www.paodeacucar.com"),
                        0,
                    )
                    .await
                    {
                        for p in parsed.products.unwrap_or_default() {
                            if let Some(norm) = normalize_gpa_product(store.id, p, &now_c) {
                                out.push(norm);
                            }
                        }
                    }
                }
                _ => {}
            }
            out
        }));
    }

    let mut dedup: HashMap<(String, String), ProductUpsertInput> = HashMap::new();
    for h in handles {
        if let Ok(list) = h.await {
            for p in list {
                dedup.insert((p.store_id.clone(), p.external_id.clone()), p);
            }
        }
    }
    let items: Vec<ProductUpsertInput> = dedup.into_values().collect();
    if items.is_empty() {
        return Ok(0);
    }

    let db_c = db.clone();
    tokio::task::spawn_blocking(move || {
        let mut conn = db_c.lock().expect("db lock poisoned");
        let (upserted, _) = upsert_products_batch(&mut conn, &items)?;
        Ok::<i64, rusqlite::Error>(upserted)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}
